use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use super::*;

pub(crate) struct QueueGate(ID3D12Fence, Sender<()>);

impl QueueGate {
    pub(crate) fn new(host: &Host, queue: usize, timeout: Duration) -> Self {
        Self::on_queue(host, &host.queues[queue], timeout)
    }

    fn on_queue(host: &Host, queue: &ID3D12CommandQueue, timeout: Duration) -> Self {
        let fence: ID3D12Fence =
            unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
        unsafe { queue.Wait(&fence, 1) }.unwrap();
        let (cancel, stopped) = channel();
        let watchdog_fence = fence.clone();
        // Keep a synchronous submission from hanging the suite if it
        // incorrectly waits for this queue before the test can resume it.
        std::thread::spawn(move || {
            if stopped.recv_timeout(timeout).is_err() {
                let _ = unsafe { watchdog_fence.Signal(1) };
            }
        });
        Self(fence, cancel)
    }

    pub(crate) fn is_closed(&self) -> bool {
        unsafe { self.0.GetCompletedValue() == 0 }
    }
}

impl Drop for QueueGate {
    fn drop(&mut self) {
        let result = unsafe { self.0.Signal(1) };
        let _ = self.1.send(());
        if !std::thread::panicking() {
            result.expect("release the host queue gate");
        }
    }
}

#[derive(Debug)]
pub(crate) struct QueueState {
    pub signalled: u64,
    pub completed: u64,
    pub waited_for_other: u64,
}

pub(crate) fn queue_state(host: &Host, queue: usize) -> QueueState {
    QueueState {
        signalled: host.signalled[queue].load(Ordering::Acquire),
        completed: unsafe { host.fences[queue].GetCompletedValue() },
        waited_for_other: host.waited.lock().unwrap_or_else(|e| e.into_inner())[queue],
    }
}

pub(crate) fn adapter_name(host: &Host) -> String {
    let adapter = host
        .adapter
        .as_ref()
        .expect("identify the test's D3D12 adapter");
    let description = unsafe { adapter.GetDesc1() }.expect("describe the test's D3D12 adapter");
    String::from_utf16_lossy(&description.Description)
        .trim_end_matches('\0')
        .to_owned()
}

#[test]
#[ignore = "requires a D3D12 adapter with graphics and copy queues"]
fn sparse_unmap_waits_for_pending_copies() {
    let host = host().expect("a D3D12 device with enhanced barriers");
    println!("D3D12 adapter: {}", adapter_name(host));
    let _submission = host.submitted.lock().unwrap();
    let gate = QueueGate::on_queue(host, &host.copy_queue, Duration::from_secs(5));
    let progress: ID3D12Fence =
        unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();

    // Publish the queued gate through the same fence as an outstanding upload.
    COPIES_UNSIGNALLED.store(true, Ordering::Relaxed);
    host.signal_copies();
    let pending = host.copy_sent.load(Ordering::Acquire);

    let ordered = host.tiles_after_copies();
    host.tiles_send(false, |graphics| {
        let waited = host.copy_waited.lock().unwrap()[crate::queues::GRAPHICS];
        assert_eq!(waited == pending, ordered, "new mapping copy policy");
        unsafe { graphics.Signal(&progress, 1) }.unwrap()
    });
    if !ordered {
        wait_for_marker(&progress, 1);
    }
    assert!(gate.is_closed(), "the copy gate timed out before the unmap");

    host.tiles_send(true, |graphics| {
        assert_eq!(
            host.copy_waited.lock().unwrap()[crate::queues::GRAPHICS],
            pending,
            "the unmap reached the graphics queue before the copy wait"
        );
        unsafe { graphics.Signal(&progress, 2) }.unwrap();
    });
    assert!(unsafe { host.copy_fence.GetCompletedValue() } < pending);
    assert_eq!(unsafe { progress.GetCompletedValue() }, if ordered { 0 } else { 1 });

    drop(gate);
    wait_for_marker(&progress, 2);
    assert!(unsafe { host.copy_fence.GetCompletedValue() } >= pending);
}

#[cfg(feature = "diagnostics")]
#[test]
#[ignore = "run in isolation with a D3D12 adapter and two host queues"]
fn fence_observer_attributes_issued_waits_once() {
    use crate::queues::*;

    let host = host().expect("a D3D12 device with enhanced barriers");
    println!("D3D12 adapter: {}", adapter_name(host));
    let mut submitted = host.submitted.lock().unwrap();
    let clock = host.card_clock().unwrap();
    for (queue, why) in [
        (GRAPHICS, WHY_TITLE),
        (COMPUTE, WHY_SHARED),
        (GRAPHICS, WHY_SEND),
        (COMPUTE, WHY_UNTOLD),
        (GRAPHICS, WHY_SETUP),
    ] {
        let producer = other(queue);
        let gate = QueueGate::new(host, producer, Duration::from_secs(5));
        let value = host.signal(&mut submitted, producer).unwrap();
        let (count, us) = wait_sample(queue, why);
        assert!(host.order(queue, value, why));
        assert!(!host.order(queue, value, why), "duplicate wait was issued");
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while clock.state.lock().unwrap().held[queue].is_none() {
            assert!(std::time::Instant::now() < deadline, "observer did not see the gate");
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(2));
        assert!(gate.is_closed());
        drop(gate);
        wait_for_marker(&host.fences[producer], value);
        while wait_sample(queue, why).1 == us {
            assert!(std::time::Instant::now() < deadline, "observer lost the wait");
            std::thread::sleep(Duration::from_millis(1));
        }
        let (issued, observed) = wait_sample(queue, why);
        assert_eq!(issued, count + 1);
        assert!(!host.order(queue, value, why), "completed wait was issued");
        println!("{} reason {why}, one synthetic wait, {} us observed", name(queue), observed - us);
    }

    // The relay owns a separate fence. Repeating behind_fetch for the
    // same mark must issue and observe just one wait on the compute queue.
    let _order = QUEUE_ORDER.lock().unwrap();
    let gate = QueueGate::new(host, GRAPHICS, Duration::from_secs(5));
    let (count, us) = wait_sample(COMPUTE, WHY_FETCH);
    // SAFETY: the queue and its fence live through the completion check.
    let fence: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    unsafe { host.queues[GRAPHICS].Signal(&fence, 1) }.unwrap();
    let previous = RELAY_FETCH.lock().unwrap().replace(FetchMark {
        fence: fence.clone(),
        value: 1,
        told: 0,
    });
    host.behind_fetch();
    host.behind_fetch();
    *RELAY_FETCH.lock().unwrap() = previous;
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while !clock.state.lock().unwrap().waits[COMPUTE].is_empty() {
        assert!(std::time::Instant::now() < deadline, "relay wait was not dequeued");
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(10));
    assert!(gate.is_closed());
    drop(gate);
    wait_for_marker(&fence, 1);
    while wait_sample(COMPUTE, WHY_FETCH).1 == us {
        assert!(std::time::Instant::now() < deadline, "observer lost the relay wait");
        std::thread::sleep(Duration::from_millis(1));
    }
    let (issued, observed) = wait_sample(COMPUTE, WHY_FETCH);
    assert_eq!(issued, count + 1);
    println!("compute relay, one synthetic wait, {} us observed", observed - us);
}

fn wait_for_marker(fence: &ID3D12Fence, value: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let completed = unsafe { fence.GetCompletedValue() };
        assert_ne!(
            completed,
            u64::MAX,
            "device removed waiting for marker {value}"
        );
        if completed >= value {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for marker {value}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
