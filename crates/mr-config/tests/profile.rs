use std::fs;
use std::os::unix::fs::PermissionsExt;

use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use tempfile::TempDir;

fn root(directory: &TempDir) -> Utf8PathBuf {
    Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap()
}

#[test]
fn a_custom_profile_uses_upstreams_layout() {
    let directory = TempDir::new().unwrap();
    let options =
        ProfileOptions { root: Some(root(&directory)), configuration: "test".to_owned(), relative_paths: true };
    let profile = Profile::open("qBittorrent", &options).unwrap();
    let base = root(&directory).join("qBittorrent_test");
    assert_eq!(profile.settings_path(), base.join("config/qBittorrent.conf"));
    assert_eq!(profile.named_settings_path("-data"), base.join("config/qBittorrent-data.conf"));
    assert!(base.join("data").is_dir() && base.join("cache").is_dir());
    assert_eq!(profile.directories.downloads, base.join("downloads"));

    assert_eq!(profile.to_portable(&base.join("downloads/x")), "downloads/x");
    assert_eq!(profile.from_portable("downloads/x".into()), base.join("downloads/x"));
    assert_eq!(profile.from_portable("/elsewhere".into()), "/elsewhere");
    assert_eq!(profile.from_portable("".into()), "");
}

#[test]
fn settings_survive_a_save_and_convert_like_qt() {
    let directory = TempDir::new().unwrap();
    let path = root(&directory).join("app.conf");
    fs::write(
        &path,
        "[A]\nyes=1\nno=false\nnumber=12\nword=x\nlist=a, b\nempty=@Invalid()\nUnknown\\Key=\"kept; as is\"\n",
    )
    .unwrap();
    let store = SettingsStore::open(path.clone()).unwrap();
    assert!(store.get("A/yes", false) && !store.get("A/no", true) && store.get("A/word", false));
    assert_eq!((store.get("A/number", 0), store.get("A/word", 7), store.get("A/missing", 7)), (12, 0, 7));
    assert_eq!(store.get("A/list", Vec::<String>::new()), ["a", "b"]);
    assert_eq!(store.get("A/list", 5), 5);
    assert!(!store.contains("A/empty"));

    store.set("A/number", &13);
    store.set("B/path", &Utf8PathBuf::from("/x/y"));
    store.save().unwrap();
    let store = SettingsStore::open(path).unwrap();
    assert_eq!(store.get("A/number", 0), 13);
    assert_eq!(store.get("B/path", Utf8PathBuf::new()), "/x/y");
    assert_eq!(store.get("A/Unknown/Key", String::new()), "kept; as is");
}

#[test]
fn an_unfinished_upstream_save_is_recovered() {
    let directory = TempDir::new().unwrap();
    let path = root(&directory).join("app.conf");
    fs::write(&path, "[A]\nk=old\n").unwrap();
    fs::write(root(&directory).join("app_new.conf"), "[A]\nk=new\n").unwrap();
    let store = SettingsStore::open(path).unwrap();
    assert_eq!(store.get("A/k", String::new()), "new");
    assert!(!root(&directory).join("app_new.conf").exists());
}

#[test]
fn a_read_only_file_is_left_alone() {
    let directory = TempDir::new().unwrap();
    let path = root(&directory).join("app.conf");
    fs::write(&path, "[A]\nk=old\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    let store = SettingsStore::open(path.clone()).unwrap();
    store.set("A/k", &"new".to_owned());
    store.save().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "[A]\nk=old\n");
}
