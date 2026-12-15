use fatrocu_core::{model::Profile, storage::Store};
use std::fs;
#[test]
fn sightings_survive_restart_without_crossing_profiles_or_importing() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("batch");
    fs::create_dir(&dir).unwrap();
    for name in ["a.xml", "b.xml", "ignore.json"] {
        fs::write(dir.join(name), b"<Invoice/>").unwrap();
    }
    fs::write(dir.join("broken.jpg"), b"bad").unwrap();
    let db = temp.path().join("store");
    let mut s = Store::open(&db).unwrap();
    let a = Profile::new("A".into(), "1234567890".into()).unwrap();
    let b = Profile::new("B".into(), "1234567891".into()).unwrap();
    for p in [&a, &b] {
        s.save_profile(p).unwrap();
    }
    let rows = s.scan_inbox(&a.id, &dir).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].copy_of.as_ref(), Some(&rows[0].path));
    assert!(rows[2].issue.is_some());
    assert!(!rows.iter().any(|r| r.seen_before));
    drop(s);
    let mut s = Store::open(&db).unwrap();
    assert!(s.scan_inbox(&a.id, &dir).unwrap()[0].seen_before);
    assert!(!s.scan_inbox(&b.id, &dir).unwrap()[0].seen_before);
    fs::write(dir.join("a.xml"), b"<Invoice id='2'/>").unwrap();
    assert!(!s.scan_inbox(&a.id, &dir).unwrap()[0].seen_before);
    assert!(s.documents().unwrap().is_empty());
    assert!(s.scan_inbox("unknown", &dir).is_err());
}

#[test]
fn refresh_distinguishes_reencoding_from_byte_copies() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("photos");
    fs::create_dir(&dir).unwrap();
    let mut store = Store::open(temp.path().join("store")).unwrap();
    let profile = Profile::new("C".into(), "1234567890".into()).unwrap();
    store.save_profile(&profile).unwrap();
    let mut scan = fatrocu_core::inbox::FolderScan::default();
    for (name, shade) in [("a.png", 50), ("b.png", 51)] {
        let im = image::GrayImage::from_fn(90, 80, |x, _| image::Luma([shade + (90 - x) as u8]));
        im.save(dir.join(name)).unwrap();
    }
    let first = scan.refresh(&mut store, &profile.id, &dir).unwrap();
    assert_eq!(first[1].similar_to.as_ref(), Some(&first[0].path));
    assert!(first[1].copy_of.is_none());
    fs::copy(dir.join("a.png"), dir.join("c.png")).unwrap();
    let next = scan.refresh(&mut store, &profile.id, &dir).unwrap();
    assert_eq!(next[2].copy_of.as_ref(), Some(&first[0].path));
    assert!(next[2].seen_before);
}
