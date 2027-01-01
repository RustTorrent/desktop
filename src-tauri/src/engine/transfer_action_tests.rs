use super::{TransferAction::*, *};

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_pending_command_cannot_override_a_different_wait_or_download() -> Result<()> {
    let root = tempfile::tempdir()?;
    let engine = Engine::with_options(
        root.path().join("downloads"),
        root.path().join("session"),
        tests::offline_options(),
        &Default::default(),
    ).await?;
    let mut bytes = b"d4:infod6:lengthi9e4:name8:held.bin12:piece lengthi16384e6:pieces20:".to_vec();
    bytes.extend([0; 20]);
    bytes.extend_from_slice(b"7:privatei1eee");
    let preview = crate::imports::preview(&bytes).unwrap();
    let approval = import_space::ImportApproval {
        demand: Arc::new(preview.layout.demand(&[0].into())),
        layout: Arc::new(preview.layout),
        allow_reuse: false,
        paused_for_space: true,
    };
    let ImportAttempt::Added(result) = engine.import_reviewed(
        bytes.clone(), None, vec![], true, None, Default::default(), Some(approval),
    ).await? else {
        anyhow::bail!("unexpected destination review");
    };
    let handle = engine.handle(result.id)?;
    handle.wait_until_initialized().await?;
    let target = TransferTarget::from_handle(&handle);
    let (id, hash) = (target.id, &target.hash);

    // The first poll must block behind an operation that is about to arm a wait.
    let lock = engine.mutations.lock().await;
    let pending = engine.apply_transfer_action(&target, Resume, None);
    tokio::pin!(pending);
    tokio::select! {
        biased;
        _ = &mut pending => panic!("resume bypassed the mutation lock"),
        _ = std::future::ready(()) => {}
    }
    let _monitor = engine.space_waits.register_resume(id, hash)?.unwrap();
    let first = engine.space_wait_key(id, hash).unwrap();
    drop(lock);
    assert!(pending.await.is_err());
    assert_eq!(engine.space_wait_key(id, hash), Some(first));

    engine.space_waits.cancel(id, hash);
    let _replacement = engine.space_waits.register_resume(id, hash)?.unwrap();
    let next = engine.space_wait_key(id, hash).unwrap();
    assert_ne!(first, next);
    for action in [Resume, Pause, Retry] {
        assert!(engine.apply_transfer_action(&target, action, Some(first)).await.is_err());
        assert_eq!(engine.space_wait_key(id, hash), Some(next));
    }
    assert!(engine.apply_transfer_action(&target, Retry, Some(next)).await.is_err());
    assert!(handle.is_paused());
    assert_eq!(engine.space_wait_key(id, hash), Some(next));

    // Explicitly resuming the current wait is still allowed.
    engine.apply_transfer_action(&target, Resume, Some(next)).await?;
    assert_eq!(engine.space_wait_key(id, hash), None);
    assert!(!handle.is_paused());
    engine.apply_transfer_action(&target, Pause, None).await?;
    assert!(handle.is_paused());
    drop(handle);

    engine.remove_confirmed(id, false, Some(hash.clone())).await?;
    assert_eq!(engine.add_bytes(bytes).await?, id);
    let replacement = engine.handle(id)?;
    replacement.wait_until_initialized().await?;
    assert!(engine.apply_transfer_action(&target, Pause, None).await.is_err());
    assert!(!replacement.is_paused());
    engine.stop().await;
    Ok(())
}
