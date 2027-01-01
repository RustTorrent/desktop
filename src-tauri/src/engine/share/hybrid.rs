use anyhow::{Context, Result, ensure};
use bencode::{BencodeValue, ByteBuf};
use serde::Deserialize;
use sha1w::{ISha256, Sha256};
use std::collections::BTreeMap;

const INVALID_LAYERS: &str =
    "Faltan datos de verificación del torrent híbrido o están dañados. Comparte el enlace magnet.";
const BLOCK_LENGTH: u64 = 16 * 1024;
pub(super) type PieceLayers<'a> = BTreeMap<ByteBuf<'a>, ByteBuf<'a>>;

#[derive(Deserialize)]
struct Version {
    #[serde(rename = "meta version")]
    version: Option<u32>,
}

#[derive(Deserialize)]
struct Layers<'a> {
    #[serde(borrow, default, rename = "piece layers")]
    layers: PieceLayers<'a>,
}

pub(super) fn verified_layers<'a>(
    info: &[u8],
    metainfo: &'a [u8],
) -> Result<Option<PieceLayers<'a>>> {
    let version: Version =
        bencode::from_bytes(info).map_err(|_| anyhow::anyhow!(super::INVALID_META))?;
    if version.version != Some(2) {
        return Ok(None);
    }
    // BEP 9 can resolve the info dictionary without fetching the outer piece layers.
    let BencodeValue::Dict(info) =
        bencode::dyn_from_bytes::<&[u8]>(info).map_err(|_| anyhow::anyhow!(INVALID_LAYERS))?
    else {
        anyhow::bail!(INVALID_LAYERS);
    };
    let Some(BencodeValue::Integer(piece_length)) = info.get(b"piece length".as_slice()) else {
        anyhow::bail!(INVALID_LAYERS);
    };
    let piece_length = u64::try_from(*piece_length).ok().context(INVALID_LAYERS)?;
    let tree = info.get(b"file tree".as_slice()).context(INVALID_LAYERS)?;
    let Layers { layers } =
        bencode::from_bytes(metainfo).map_err(|_| anyhow::anyhow!(INVALID_LAYERS))?;
    ensure!(
        piece_length >= BLOCK_LENGTH && piece_length.is_power_of_two(),
        INVALID_LAYERS
    );
    let mut required = BTreeMap::new();
    required_roots(tree, piece_length, &mut required)?;
    ensure!(required.len() == layers.len(), INVALID_LAYERS);
    for (root, count) in required {
        let hashes = layers.get(root).context(INVALID_LAYERS)?.0;
        ensure!(
            hashes.len().is_multiple_of(32) && hashes.len() as u64 / 32 == count,
            INVALID_LAYERS
        );
        ensure!(merkle_root(hashes, piece_length) == root, INVALID_LAYERS);
    }
    Ok(Some(layers))
}

fn required_roots<'a>(
    node: &BencodeValue<&'a [u8]>,
    piece_length: u64,
    roots: &mut BTreeMap<&'a [u8], u64>,
) -> Result<()> {
    let BencodeValue::Dict(entries) = node else {
        anyhow::bail!(INVALID_LAYERS);
    };
    for (name, child) in entries {
        if !name.is_empty() {
            required_roots(child, piece_length, roots)?;
            continue;
        }
        ensure!(entries.len() == 1, INVALID_LAYERS);
        let BencodeValue::Dict(properties) = child else {
            anyhow::bail!(INVALID_LAYERS);
        };
        if matches!(properties.get(b"attr".as_slice()), Some(BencodeValue::Bytes(attrs)) if attrs.contains(&b'l'))
        {
            continue;
        }
        let Some(BencodeValue::Integer(length)) = properties.get(b"length".as_slice()) else {
            anyhow::bail!(INVALID_LAYERS);
        };
        let length = u64::try_from(*length).ok().context(INVALID_LAYERS)?;
        if length > 0 {
            let Some(BencodeValue::Bytes(root)) = properties.get(b"pieces root".as_slice()) else {
                anyhow::bail!(INVALID_LAYERS);
            };
            ensure!(root.len() == 32, INVALID_LAYERS);
            if length > piece_length {
                let count = length.div_ceil(piece_length);
                ensure!(
                    roots.insert(*root, count).is_none_or(|old| old == count),
                    INVALID_LAYERS
                );
            }
        }
    }
    Ok(())
}

fn parent_hash(left: &[u8], right: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(left);
    hash.update(right);
    hash.finish()
}

fn merkle_root(hashes: &[u8], piece_length: u64) -> [u8; 32] {
    // Pad to the next complete tree with zero block hashes, raised to the piece layer.
    let mut padding = [0; 32];
    for _ in 0..(piece_length / BLOCK_LENGTH).ilog2() {
        padding = parent_hash(&padding, &padding);
    }
    let mut level: Vec<[u8; 32]> = hashes
        .chunks_exact(32)
        .map(|chunk| chunk.try_into().unwrap())
        .collect();
    level.resize(level.len().next_power_of_two(), padding);
    while level.len() > 1 {
        for i in 0..level.len() / 2 {
            level[i] = parent_hash(&level[2 * i], &level[2 * i + 1]);
        }
        level.truncate(level.len() / 2);
    }
    level[0]
}
