use genea_media_local::LocalMediaStore;
use genea_storage_api::conformance::run_media_conformance;
use genea_storage_api::{MediaStore, PutMedia};

#[tokio::test]
async fn local_media_store_passes_conformance() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = LocalMediaStore::open(directory.path().join("media"))
        .await
        .expect("open");
    run_media_conformance(&store)
        .await
        .expect("media conformance");
}

#[tokio::test]
async fn content_addressing_is_stable_and_deduplicated() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = LocalMediaStore::open(directory.path()).await.expect("open");
    let first = store
        .put(PutMedia {
            file_name: "a.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            bytes: b"same".to_vec(),
        })
        .await
        .expect("put");
    let second = store
        .put(PutMedia {
            file_name: "b.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            bytes: b"same".to_vec(),
        })
        .await
        .expect("put");
    assert_eq!(first.key, second.key);
    assert_eq!(first.content_hash, second.content_hash);
    assert!(directory.path().join(&first.key).exists());
}

#[tokio::test]
async fn unknown_keys_are_rejected_before_touching_the_filesystem() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = LocalMediaStore::open(directory.path()).await.expect("open");
    assert!(store.get("../../etc/passwd").await.is_err());
    assert!(store.exists("ABCDEF/whatever").await.is_err());
}

#[tokio::test]
async fn delete_is_idempotent() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = LocalMediaStore::open(directory.path()).await.expect("open");
    let object = store
        .put(PutMedia {
            file_name: "x.bin".to_owned(),
            mime_type: "application/octet-stream".to_owned(),
            bytes: vec![1, 2, 3],
        })
        .await
        .expect("put");
    assert!(store.delete(&object.key).await.expect("delete"));
    assert!(!store.delete(&object.key).await.expect("delete twice"));
}
