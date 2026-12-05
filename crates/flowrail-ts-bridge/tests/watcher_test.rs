use flowrail_ts_bridge::watcher::{BackgroundWatcher, WatcherEvent};
use std::fs;
use std::thread;
use std::time::{Duration, SystemTime};

#[test]
fn test_watcher_detects_creation_and_modification() {
    let temp_dir = std::env::temp_dir().join("flowrail_watcher_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let (mut watcher, rx) = BackgroundWatcher::spawn(temp_dir.clone(), Duration::from_millis(50));

    // Create a new TS file
    let file_path = temp_dir.join("order.ts");
    fs::write(&file_path, "export interface Order { id: string; }").unwrap();

    // Expect Created event
    let event = rx.recv_timeout(Duration::from_millis(500)).unwrap();
    assert_eq!(event, WatcherEvent::Created(file_path.clone()));

    // Sleep briefly to ensure mtime advances
    thread::sleep(Duration::from_millis(100));

    // Modify the file
    fs::write(
        &file_path,
        "export interface Order { id: string; total: number; }",
    )
    .unwrap();

    let event2 = rx.recv_timeout(Duration::from_millis(500)).unwrap();
    assert_eq!(event2, WatcherEvent::Modified(file_path.clone()));

    watcher.stop();
    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_watcher_detects_backward_mtime_change() {
    let temp_dir = std::env::temp_dir().join("flowrail_watcher_backward_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    // Initial file pinned to a fixed later timestamp (no wall-clock reliance)
    let file_path = temp_dir.join("a.ts");
    fs::write(&file_path, "export const a: number = 1;").unwrap();
    let later = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
    fs::File::open(&file_path)
        .unwrap()
        .set_modified(later)
        .unwrap();

    let (mut watcher, rx) = BackgroundWatcher::spawn(temp_dir.clone(), Duration::from_millis(50));

    // Replace contents via a staging file so the path atomically gains an older mtime
    let staging = temp_dir.join("staging.tmp");
    fs::write(&staging, "export const a: number = 2;").unwrap();
    let earlier = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::open(&staging)
        .unwrap()
        .set_modified(earlier)
        .unwrap();
    fs::rename(&staging, &file_path).unwrap();

    // The backward timestamp change must emit Modified exactly once
    let event = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(event, WatcherEvent::Modified(file_path.clone()));

    // A stable mtime must not emit repeated events
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

    watcher.stop();
    let _ = fs::remove_dir_all(&temp_dir);
}
