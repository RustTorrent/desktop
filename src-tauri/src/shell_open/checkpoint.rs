use super::*;
use anyhow::ensure;
use serde::{Deserialize, Serialize};

// Only ordinal positions go into this file. The original receipt holds the
// file paths, magnet URLs and their order, even while a reader denies deletion.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    receipt: String,
    original_count: usize,
    remaining: Vec<usize>,
}

impl Checkpoint {
    fn read(receipt: &Path) -> Result<Option<Self>> {
        let path = receipt.with_extension("checkpoint");
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(meta.is_file() && meta.len() < 16 * 1024 * 1024, "Invalid shell checkpoint");
        let saved: Self = serde_json::from_reader(BufReader::new(fs::File::open(path)?))?;
        ensure!(receipt.file_name().and_then(|s| s.to_str()) == Some(saved.receipt.as_str())
            && saved.remaining.last().is_none_or(|&i| i < saved.original_count)
            && saved.remaining.windows(2).all(|p| p[0] < p[1]), "Invalid shell checkpoint");
        Ok(Some(saved))
    }
}

pub(super) fn save(receipt: &Path, original_count: usize, remaining: &[usize]) -> Result<()> {
    Checkpoint::read(receipt)?; // An unrelated file at this name must survive.
    let name = receipt.file_name().and_then(|s| s.to_str()).ok_or_else(|| anyhow::anyhow!("Invalid receipt"))?;
    crate::folders::write_json(&receipt.with_extension("checkpoint"), &Checkpoint {
        receipt: name.to_owned(), original_count, remaining: remaining.to_vec(),
    })
}

pub(super) fn clear(receipt: &Path) -> Result<()> {
    if Checkpoint::read(receipt)?.is_some() { fs::remove_file(receipt.with_extension("checkpoint"))?; }
    Ok(())
}

pub(super) fn recover(receipt: &Path, items: &mut Vec<OpenItem>) -> Result<()> {
    let Some(saved) = Checkpoint::read(receipt)? else { return Ok(()) };
    if saved.original_count == items.len() {
        let kept: Vec<_> = saved.remaining.iter().map(|&i| items[i].clone()).collect();
        crate::folders::write_json(receipt, &kept)?;
        *items = kept;
    } else {
        // A process can exit after the primary write and before unlinking this file.
        ensure!(items.len() <= saved.remaining.len(), "Shell receipt changed unexpectedly");
    }
    fs::remove_file(receipt.with_extension("checkpoint"))?;
    Ok(())
}
