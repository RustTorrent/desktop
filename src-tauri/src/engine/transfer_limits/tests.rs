use super::*;
use std::num::NonZeroU32;

async fn add(engine: &Engine, name: &str) -> Result<TransferLimitEdit> {
    let bytes = format!(
        "d4:infod6:lengthi5e4:name{}:{name}12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee",
        name.len()
    );
    let id = engine.import_prepared(bytes.into_bytes(), None, vec![], true, None).await?.id;
    let handle = engine.handle(id)?;
    handle.wait_until_initialized().await?;
    engine.begin_transfer_limits(id, &handle.info_hash().as_string())
}

fn rates(download: u32, upload: u32) -> LimitsConfig {
    LimitsConfig {
        download_bps: NonZeroU32::new(download),
        upload_bps: NonZeroU32::new(upload),
    }
}

#[tokio::test]
async fn group_limits_keep_exact_live_rates_and_survive_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let downloads = temp.path().join("downloads");
    let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
    let global = engine.bandwidth();
    let first = add(&engine, "one.wav").await?;
    let second = add(&engine, "two.wav").await?;
    let other = add(&engine, "other.wav").await?;
    let handle = engine.handle(first.id)?;
    engine.session.replace_rate_limits(&handle, rates(300, 17)).await?;
    engine.session.replace_rate_limits(&engine.handle(second.id)?, rates(4096, 1025)).await?;
    let edits = [
        engine.begin_transfer_limits(first.id, &first.hash)?,
        engine.begin_transfer_limits(second.id, &second.hash)?,
    ];
    // The first download displays as 1 KiB/s. Explicitly setting 1 must
    // replace 300 B/s, while a concurrent upload change stays byte-exact.
    assert_eq!(edits[0].previous.download_kib, 1);
    engine.session.replace_rate_limits(&handle, rates(300, 993)).await?;
    engine.save_transfer_group_limits(&edits, Some(1), None).await?;
    assert_eq!(engine.transfer_limit_edit_rates(&first)?, rates(1024, 993));
    assert_eq!(engine.transfer_limit_edit_rates(&second)?, rates(1024, 1025));
    engine.resume(first.id).await?;
    engine.session.replace_rate_limits(&handle, rates(2345, 993)).await?;
    engine.save_transfer_group_limits(&edits, None, Some(0)).await?;
    assert_eq!(engine.transfer_limit_edit_rates(&first)?, rates(2345, 0));
    assert_eq!(engine.transfer_limit_edit_rates(&second)?, rates(1024, 0));
    assert!(!handle.is_paused());
    assert!(engine.handle(second.id)?.is_paused());
    assert_eq!(engine.transfer_limit_edit_rates(&other)?, rates(0, 0));
    assert_eq!(engine.bandwidth(), global);
    engine.pause(first.id).await?;
    engine.stop().await;
    drop(handle);
    drop(engine);

    let engine = Engine::new(downloads, state.clone(), false).await?;
    let restored = [
        engine.begin_transfer_limits(first.id, &first.hash)?,
        engine.begin_transfer_limits(second.id, &second.hash)?,
    ];
    assert_eq!(engine.transfer_limit_edit_rates(&restored[0])?, rates(2345, 0));
    assert_eq!(engine.transfer_limit_edit_rates(&restored[1])?, rates(1024, 0));
    engine.save_transfer_group_limits(&restored, Some(0), Some(MAX_RATE_KIB)).await?;
    for edit in &restored {
        assert!(engine.handle(edit.id)?.is_paused());
        assert_eq!(engine.transfer_limit_edit_rates(edit)?, rates(0, MAX_RATE_KIB * 1024));
    }
    engine.save_transfer_group_limits(&restored, Some(0), Some(0)).await?;
    let json: serde_json::Value = serde_json::from_slice(&fs::read(state.join("session.json"))?)?;
    for edit in &restored {
        assert_eq!(engine.transfer_limit_edit_rates(edit)?, rates(0, 0));
        assert!(json["torrents"][edit.id.to_string()].get("ratelimits").is_none());
    }
    engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn group_limits_reject_stale_or_invalid_selections() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let engine = Engine::new(temp.path().join("downloads"), state.clone(), false).await?;
    let edits = [add(&engine, "one.wav").await?, add(&engine, "two.wav").await?];
    let duplicate = [edits[0].clone(), edits[0].clone()];
    let session = state.join("session.json");
    let saved = fs::read(&session)?;
    assert!(engine.save_transfer_group_limits(&[], Some(1), None).await.is_err());
    assert!(engine.save_transfer_group_limits(&duplicate, Some(1), None).await.is_err());
    for (down, up) in [(Some(u32::MAX), Some(1)), (Some(1), Some(MAX_RATE_KIB + 1))] {
        assert!(engine.save_transfer_group_limits(&edits, down, up).await.is_err());
    }
    assert_eq!(fs::read(&session)?, saved);

    let old = engine.handle(edits[1].id)?;
    engine.remove(edits[1].id).await?;
    assert!(engine.save_transfer_group_limits(&edits, Some(3), Some(5)).await.is_err());
    let new = add(&engine, "two.wav").await?;
    assert_eq!(new.id, edits[1].id);
    assert_eq!(new.hash, edits[1].hash);
    assert!(!new.same_transfer(&edits[1]));
    let saved = fs::read(&session)?;
    assert!(engine.save_transfer_group_limits(&edits, Some(3), Some(5)).await.is_err());
    // The session also checks handle identity if removal races with the caller.
    let handles = [engine.handle(edits[0].id)?, old];
    assert!(engine.session.replace_rate_limits_batch(&handles, Some(1024), None).await.is_err());
    assert_eq!(fs::read(&session)?, saved);
    assert_eq!(engine.transfer_limit_edit_rates(&edits[0])?, rates(0, 0));
    assert_eq!(engine.transfer_limit_edit_rates(&new)?, rates(0, 0));
    engine.stop().await;
    Ok(())
}

#[tokio::test]
async fn group_limits_do_not_partially_commit_failed_writes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let downloads = temp.path().join("downloads");
    let engine = Engine::new(downloads.clone(), state.clone(), false).await?;
    let edits = [add(&engine, "one.wav").await?, add(&engine, "two.wav").await?];
    engine.save_transfer_group_limits(&edits, Some(3), Some(5)).await?;
    let session = state.join("session.json");
    let saved = fs::read(&session)?;
    let blocked = state.join("session.json.tmp");
    fs::create_dir(&blocked)?;
    // No-op edits must not attempt to write even when storage is unavailable.
    engine.save_transfer_group_limits(&edits, None, None).await?;
    engine.save_transfer_group_limits(&edits, Some(3), Some(5)).await?;
    assert!(engine.save_transfer_group_limits(&edits, Some(0), Some(7)).await.is_err());
    assert_eq!(fs::read(&session)?, saved);
    for edit in &edits {
        assert_eq!(engine.transfer_limit_edit_rates(edit)?, rates(3072, 5120));
    }
    fs::remove_dir(blocked)?;
    // A later independent write must not leak failed changes from the JSON cache.
    engine.resume(edits[0].id).await?;
    engine.pause(edits[0].id).await?;
    engine.stop().await;
    drop(engine);
    let engine = Engine::new(downloads, state, false).await?;
    for edit in &edits {
        assert_eq!(engine.transfer_rates(edit.id, &edit.hash)?, rates(3072, 5120));
    }
    engine.stop().await;
    Ok(())
}
