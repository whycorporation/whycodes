use super::*;
use crate::token::OAuthToken;

fn token() -> ProviderAuth {
    ProviderAuth {
        method: "oauth".to_string(),
        validated_at: None,
        token: OAuthToken {
            access_token: "acc".to_string(),
            refresh_token: Some("ref".to_string()),
            expires_at: None,
            extra: Default::default(),
        },
    }
}

#[test]
fn roundtrip_set_get_remove() {
    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::new(dir.path());
    assert!(store.get("anthropic").unwrap().is_none());
    store.set("anthropic", token()).unwrap();
    assert!(store.get("anthropic").unwrap().is_some());
    assert!(store.remove("anthropic").unwrap());
    assert!(store.get("anthropic").unwrap().is_none());
    assert!(!store.remove("anthropic").unwrap());
    store.set("openai", token()).unwrap();
    store.set("anthropic", token()).unwrap();
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].0, "anthropic");
    assert!(store.path().ends_with("auth.json"));
}

#[test]
fn reports_io_and_json_errors() {
    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::new(dir.path());
    std::fs::create_dir(store.path()).unwrap();
    assert!(matches!(store.get("openai"), Err(AuthError::Io(_))));

    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::new(dir.path());
    std::fs::write(store.path(), "not json").unwrap();
    #[cfg(unix)]
    set_owner_only(store.path()).unwrap();
    assert!(matches!(store.get("openai"), Err(AuthError::Json(_))));

    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::new(&dir.path().join("nested/data"));
    store.set("openai", token()).unwrap();
    assert!(store.path().is_file());
}

#[cfg(unix)]
#[test]
fn store_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::new(dir.path());
    store.set("openai", token()).unwrap();
    let mode = std::fs::metadata(store.path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[cfg(unix)]
#[test]
fn refuses_world_readable_store() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::new(dir.path());
    store.set("openai", token()).unwrap();
    std::fs::set_permissions(store.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = store.get("openai").unwrap_err();
    assert!(matches!(err, AuthError::InsecureStorePermissions(_)));
}

#[test]
fn a_failed_replace_leaves_no_temp_file_behind() {
    let dir = tempfile::tempdir().unwrap();
    // A non-empty directory cannot be replaced by a file.
    let target = dir.path().join("auth.json");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep"), "x").unwrap();
    assert!(write_private(&target, b"{}").is_err());
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["auth.json"]);
}

#[cfg(unix)]
#[test]
fn the_temp_file_is_owner_only_before_it_is_renamed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("auth.json");
    write_private(&target, b"{}").unwrap();
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn concurrent_writers_do_not_lose_each_others_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let writers: Vec<_> = (0..8)
        .map(|i| {
            let path = path.clone();
            std::thread::spawn(move || {
                TokenStore::new(&path)
                    .set(&format!("provider{i}"), token())
                    .unwrap();
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    assert_eq!(TokenStore::new(&path).list().unwrap().len(), 8);
}

#[test]
fn a_store_whose_lock_cannot_be_opened_reports_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::new(dir.path());
    std::fs::create_dir(dir.path().join("auth.json.lock")).unwrap();
    assert!(matches!(
        store.set("openai", token()),
        Err(AuthError::Io(_))
    ));
    assert!(matches!(store.remove("openai"), Err(AuthError::Io(_))));
}
