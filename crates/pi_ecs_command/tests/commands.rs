use pi_ecs_command::command::*;

#[cfg(not(target_family = "wasm"))]
#[test]
fn concurrent_submissions_are_visible_once() {
    let mut hub = CommandHub::new().unwrap();
    hub.register::<u32>(CommandCapacity::Unbounded).unwrap();
    let sender = hub.sender::<u32>().unwrap();
    let mut receiver = hub.receiver::<u32>().unwrap();
    let start = std::sync::Barrier::new(5);
    std::thread::scope(|scope| {
        for worker in 0..4 {
            let start = &start;
            let sender = sender.clone();
            scope.spawn(move || {
                start.wait();
                for item in 0..128 {
                    let value = worker * 128 + item;
                    assert!(sender.send(value).is_ok());
                }
            });
        }
        start.wait();
    });
    let mut values: Vec<_> = receiver.read().unwrap().collect();
    values.sort_unstable();
    assert_eq!(values, (0..512).collect::<Vec<_>>());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn external_handles_observe_close_before_payload_cleanup_finishes() {
    use std::{sync::mpsc, time::Duration};
    struct OnDrop(Option<Box<dyn FnOnce() + Send>>);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            if let Some(callback) = self.0.take() {
                callback();
            }
        }
    }

    let mut hub = CommandHub::new().unwrap();
    hub.register::<OnDrop>(CommandCapacity::Unbounded).unwrap();
    let sender = hub.sender::<OnDrop>().unwrap();
    let mut receiver = hub.receiver::<OnDrop>().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    assert!(sender
        .send(OnDrop(Some(Box::new(move || {
            entered_tx.send(()).unwrap();
            resume_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }))))
        .is_ok());

    std::thread::scope(|scope| {
        scope.spawn(move || hub.close());
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let rejected = sender.send(OnDrop(None));
        let read_rejected = receiver.read().is_err();
        resume_tx.send(()).unwrap();
        assert!(rejected.is_err());
        assert!(read_rejected);
    });
}

#[test]
fn registration_and_receiver_qualification_are_transactional() {
    let mut hub = CommandHub::new().unwrap();
    assert!(hub.sender::<u32>().is_err());
    hub.register::<u32>(CommandCapacity::Unbounded).unwrap();
    hub.register::<u32>(CommandCapacity::Unbounded).unwrap();
    assert!(hub
        .register::<u32>(CommandCapacity::Bounded(
            std::num::NonZeroUsize::new(1).unwrap()
        ))
        .is_err());
    let sender = hub.sender::<u32>().unwrap();
    let receiver = hub.receiver::<u32>().unwrap();
    assert!(hub.receiver::<u32>().is_err());
    drop(receiver);
    let receiver = hub.receiver::<u32>().unwrap();
    drop(receiver);
    drop(sender);
    hub.close();
    assert!(hub.register::<u64>(CommandCapacity::Unbounded).is_err());
    assert!(hub.sender::<u32>().is_err());
    assert!(hub.receiver::<u32>().is_err());
}

#[test]
fn send_returns_capacity_input_and_batches_have_fixed_bounds() {
    let mut hub = CommandHub::new().unwrap();
    hub.register::<String>(CommandCapacity::Bounded(
        std::num::NonZeroUsize::new(2).unwrap(),
    ))
    .unwrap();
    let sender = hub.sender::<String>().unwrap();
    let clone = sender.clone();
    assert!(sender.send("first".into()).is_ok());
    assert!(clone.send("second".into()).is_ok());
    let rejected = sender.send("returned".into()).err().unwrap();
    assert_eq!(rejected.command, "returned");
    let mut receiver = hub.receiver::<String>().unwrap();
    {
        let mut batch = receiver.read().unwrap();
        assert_eq!(batch.next().as_deref(), Some("first"));
        assert!(clone.send("later".into()).is_ok());
        assert_eq!(batch.next().as_deref(), Some("second"));
        assert_eq!(batch.next(), None);
    }
    drop(receiver);
    let mut receiver = hub.receiver::<String>().unwrap();
    assert_eq!(receiver.read().unwrap().collect::<Vec<_>>(), vec!["later"]);
    assert!(sender.send("preserved".into()).is_ok());
    {
        let _batch = receiver.read().unwrap();
    }
    assert_eq!(
        receiver.read().unwrap().next().as_deref(),
        Some("preserved")
    );
    hub.close();
    assert!(receiver.read().is_err());
    assert_eq!(
        sender.send("closed".into()).err().unwrap().command,
        "closed"
    );
}

struct Probe {
    id: u32,
    drops: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
    callback: Option<fn()>,
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.drops.lock().unwrap().push(self.id);
        if let Some(callback) = self.callback {
            callback();
        }
    }
}
thread_local! {
    static REENTER: std::cell::RefCell<Option<CommandSender<Probe>>> = const { std::cell::RefCell::new(None) };
}
fn reenter_open() {
    REENTER.with(|slot| {
        let slot = slot.borrow();
        let sender = slot.as_ref().unwrap();
        assert!(sender
            .send(Probe {
                id: 99,
                drops: Default::default(),
                callback: None
            })
            .is_ok());
    });
}
fn reenter_closed() {
    REENTER.with(|slot| {
        let slot = slot.borrow();
        let sender = slot.as_ref().unwrap();
        assert!(sender
            .send(Probe {
                id: 99,
                drops: Default::default(),
                callback: None
            })
            .is_err());
    });
}
#[test]
fn consume_and_close_release_payloads_once_outside_internal_borrows() {
    for explicit in [false, true] {
        let drops = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut hub = CommandHub::new().unwrap();
        hub.register::<Probe>(CommandCapacity::Bounded(
            std::num::NonZeroUsize::new(3).unwrap(),
        ))
        .unwrap();
        let sender = hub.sender::<Probe>().unwrap();
        REENTER.with(|slot| *slot.borrow_mut() = Some(sender.clone()));
        assert!(sender
            .send(Probe {
                id: 1,
                drops: drops.clone(),
                callback: Some(reenter_open)
            })
            .is_ok());
        let mut receiver = hub.receiver::<Probe>().unwrap();
        let item = receiver.read().unwrap().next().unwrap();
        drop(item);
        assert_eq!(*drops.lock().unwrap(), vec![1]);
        drop(receiver.read().unwrap().next().unwrap());
        assert!(sender
            .send(Probe {
                id: 2,
                drops: drops.clone(),
                callback: Some(reenter_closed)
            })
            .is_ok());
        assert!(sender
            .send(Probe {
                id: 3,
                drops: drops.clone(),
                callback: Some(reenter_closed)
            })
            .is_ok());
        let mut batch = receiver.read().unwrap();
        if explicit {
            hub.close();
            hub.close();
        }
        drop(hub);
        assert!(batch.next().is_none());
        drop(batch);
        assert!(receiver.read().is_err());
        let mut actual = drops.lock().unwrap().clone();
        actual.sort();
        assert_eq!(actual, vec![1, 2, 3]);
        drop(receiver);
        REENTER.with(|slot| *slot.borrow_mut() = None);
        drop(sender);
        let mut actual = drops.lock().unwrap().clone();
        actual.sort();
        assert_eq!(actual, vec![1, 2, 3]);
    }
}

fn panic_on_drop() {
    panic!("user destructor");
}
#[test]
fn destructor_panic_keeps_service_closed_without_retrying_removed_values() {
    let drops = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut hub = CommandHub::new().unwrap();
    hub.register::<Probe>(CommandCapacity::Unbounded).unwrap();
    let sender = hub.sender::<Probe>().unwrap();
    let mut receiver = hub.receiver::<Probe>().unwrap();
    assert!(sender
        .send(Probe {
            id: 7,
            drops: drops.clone(),
            callback: Some(panic_on_drop)
        })
        .is_ok());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hub.close()));
    assert!(result.is_err());
    assert_eq!(*drops.lock().unwrap(), vec![7]);
    assert!(receiver.read().is_err());
    let rejected = sender
        .send(Probe {
            id: 8,
            drops: drops.clone(),
            callback: None,
        })
        .err()
        .unwrap();
    assert_eq!(rejected.command.id, 8);
    hub.close();
    drop(hub);
    assert_eq!(*drops.lock().unwrap(), vec![7]);
    drop(rejected);
    assert_eq!(*drops.lock().unwrap(), vec![7, 8]);
}

#[test]
fn empty_service_can_close_repeatedly() {
    let mut hub = CommandHub::new().expect("construct service");
    hub.close();
    hub.close();
}
