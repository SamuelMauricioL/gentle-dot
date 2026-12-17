//! A capture that runs on a thread of its own and polls the device for packets: starting it
//! with a bounded wait, delivering until a close, and closing it. Nothing here touches a device,
//! so it is compiled on every platform and its tests run on all of them; the Windows
//! microphone (`wasapi`) is what uses it.

use super::{AudioSink, SinkSlot, Stream, VoiceError};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

/// Where the capture thread says whether the device started.
pub(crate) type Ready = mpsc::Sender<Result<(), VoiceError>>;

/// What the capture thread shares with the stream: the sink slot it delivers to and the count of
/// buffers the device has delivered, whoever owns it (T9).
#[derive(Clone)]
pub(crate) struct CaptureIo {
    slot: SinkSlot,
    frames: Arc<AtomicU64>,
}

impl CaptureIo {
    pub(crate) fn new(slot: SinkSlot) -> Self {
        CaptureIo { slot, frames: Arc::new(AtomicU64::new(0)) }
    }

    /// One buffer from the device: counts it whether or not a sink is attached, then delivers it to
    /// whichever sink the slot holds right now. The slot is cloned and released before any work,
    /// so a swap on another thread never waits for the audio thread.
    pub(crate) fn deliver(&self, samples: &[f32]) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        let sink = self.slot.read().ok().and_then(|slot| slot.clone());
        if let Some(sink) = sink {
            sink.audio(samples);
        }
    }

    /// The device failed or went away: reported through whoever owns the capture at that moment.
    pub(crate) fn failed(&self, message: &str) {
        let sink = self.slot.read().ok().and_then(|slot| slot.clone());
        if let Some(sink) = sink {
            sink.failed(message);
        }
    }
}

pub(crate) fn failed_to_start(error: impl std::fmt::Display) -> VoiceError {
    VoiceError::Failed(format!("The microphone could not start: {error}"))
}

/// Runs `run` on the capture thread and waits up to `wait` for it to say whether the device
/// started. The device can block inside activation or start indefinitely (Windows does), so a
/// timeout does not wait for the thread: it closes the stream and stops listening, and the
/// thread, once the device returns, finds nobody waiting, stops the device, and ends without
/// capturing.
pub(crate) fn launch(
    slot: SinkSlot,
    run: impl FnOnce(Arc<AtomicBool>, Ready, CaptureIo) + Send + 'static,
    wait: Duration,
) -> Result<CaptureStream, VoiceError> {
    let closed = Arc::new(AtomicBool::new(false));
    let (ready, started) = mpsc::channel();
    let flag = closed.clone();
    let io = CaptureIo::new(slot);
    let thread_io = io.clone();
    let thread = std::thread::Builder::new()
        .name("voice-capture".into())
        .spawn(move || run(flag, ready, thread_io))
        .map_err(failed_to_start)?;
    let mut stream = CaptureStream { closed, thread: Some(thread), io };
    match started.recv_timeout(wait) {
        Ok(Ok(())) => Ok(stream),
        Ok(Err(error)) => {
            stream.close();
            Err(error)
        }
        Err(_) => {
            stream.closed.store(true, Ordering::SeqCst);
            drop(stream.thread.take());
            drop(started);
            Err(failed_to_start("the audio device did not answer"))
        }
    }
}

/// Delivers waiting packets, then sleeps a poll, until the stream is closed. The flag is checked
/// before every packet, so a device that always has another one ready cannot keep the capture
/// going after a close.
pub(crate) fn pump<E>(
    mut waiting: impl FnMut() -> Result<u32, E>,
    mut read: impl FnMut() -> Result<Vec<f32>, E>,
    closed: &AtomicBool,
    mut deliver: impl FnMut(&[f32]),
    poll: Duration,
) -> Result<(), E> {
    while !closed.load(Ordering::SeqCst) {
        while !closed.load(Ordering::SeqCst) && waiting()? > 0 {
            let samples = read()?;
            if !samples.is_empty() {
                deliver(&samples);
            }
        }
        std::thread::sleep(poll);
    }
    Ok(())
}

/// The open capture: closing it raises the flag the thread polls and waits for the thread.
pub(crate) struct CaptureStream {
    closed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    io: CaptureIo,
}

impl Stream for CaptureStream {
    fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            // A failure reported from the capture thread closes the stream on that same thread
            // (the machine discards the recording there); it is already on its way out.
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }

    fn select(&mut self, sink: Option<AudioSink>) {
        // A poisoned lock would leave the capture thread reading an older sink, which is still
        // better than a panic on the swap: the stale sink filters itself by its own id.
        if let Ok(mut slot) = self.io.slot.write() {
            *slot = sink;
        }
    }

    fn frames(&self) -> u64 {
        self.io.frames.load(Ordering::Relaxed)
    }
}

impl Drop for CaptureStream {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{AudioSink, Listener, SinkSlot};
    use std::sync::Mutex;
    use std::time::Instant;

    #[test]
    fn a_close_ends_capture_even_while_packets_keep_arriving() {
        let closed = Arc::new(AtomicBool::new(false));
        let delivered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (done, finished) = mpsc::channel();
        let (flag, count) = (closed.clone(), delivered.clone());
        std::thread::spawn(move || {
            // Another packet is always ready, as when delivery keeps up with the device only just.
            let result = pump(
                || Ok::<u32, ()>(1),
                || Ok(vec![0.25; 160]),
                &flag,
                |_| {
                    count.fetch_add(1, Ordering::SeqCst);
                },
                Duration::from_millis(1),
            );
            let _ = done.send(result);
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while delivered.load(Ordering::SeqCst) < 10 {
            assert!(Instant::now() < deadline, "packets flow");
            std::thread::yield_now();
        }
        closed.store(true, Ordering::SeqCst);
        assert_eq!(finished.recv_timeout(Duration::from_secs(2)), Ok(Ok(())), "the close ends the capture");
        let after = delivered.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(delivered.load(Ordering::SeqCst), after, "nothing is delivered once the capture ended");
    }

    #[test]
    fn a_device_that_never_answers_times_out_without_waiting_for_the_device() {
        let (outcome, observed) = mpsc::channel();
        let started = Instant::now();
        let result = launch(
            SinkSlot::default(),
            move |closed, ready, _| {
                // The device is still activating when the wait runs out.
                std::thread::sleep(Duration::from_millis(600));
                let nobody_waiting = ready.send(Ok(())).is_err();
                let _ = outcome.send((nobody_waiting, closed.load(Ordering::SeqCst)));
            },
            Duration::from_millis(50),
        );
        assert!(started.elapsed() < Duration::from_millis(400), "the timeout does not wait for the device");
        assert_eq!(
            result.err(),
            Some(VoiceError::Failed("The microphone could not start: the audio device did not answer".into()))
        );
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(3)),
            Ok((true, true)),
            "the late thread finds nobody waiting and the stream closed, so it stops the device without capturing"
        );
    }

    #[test]
    fn a_start_failure_is_returned_once_the_thread_ended() {
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        let result = launch(
            SinkSlot::default(),
            move |_, ready, _| {
                let _ = ready.send(Err(VoiceError::NoMicrophone));
                std::thread::sleep(Duration::from_millis(50));
                flag.store(true, Ordering::SeqCst);
            },
            Duration::from_secs(2),
        );
        assert_eq!(result.err(), Some(VoiceError::NoMicrophone));
        assert!(ended.load(Ordering::SeqCst), "open waits for the failed capture thread to end");
    }

    #[test]
    fn closing_or_dropping_waits_for_the_capture_thread_and_closing_twice_is_harmless() {
        for drop_it in [false, true] {
            let ended = Arc::new(AtomicBool::new(false));
            let flag = ended.clone();
            let mut stream = launch(
                SinkSlot::default(),
                move |closed, ready, _| {
                    let _ = ready.send(Ok(()));
                    while !closed.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    std::thread::sleep(Duration::from_millis(30));
                    flag.store(true, Ordering::SeqCst);
                },
                Duration::from_secs(2),
            )
            .unwrap();
            if drop_it {
                drop(stream);
            } else {
                stream.close();
                stream.close();
            }
            assert!(ended.load(Ordering::SeqCst), "drop={drop_it}: the thread ended before close returned");
        }
    }

    /// A device failure while recording reports `Sink::failed` on the capture thread, and the
    /// machine discards the recording there, closing the stream from inside the thread it joins.
    #[test]
    fn a_close_from_the_capture_thread_itself_ends_it_without_blocking() {
        let (hand_over, stream_arrives) = mpsc::channel::<CaptureStream>();
        let (closed_itself, observed) = mpsc::channel();
        let stream = launch(
            SinkSlot::default(),
            move |closed, ready, _| {
                let _ = ready.send(Ok(()));
                let Ok(mut stream) = stream_arrives.recv() else { return };
                stream.close();
                let _ = closed_itself.send(closed.load(Ordering::SeqCst));
                drop(stream);
                let _ = closed_itself.send(true);
            },
            Duration::from_secs(2),
        )
        .unwrap();
        hand_over.send(stream).unwrap();
        // Bounded, so a self-join fails the test instead of hanging the suite.
        let wait = Duration::from_secs(2);
        assert_eq!(observed.recv_timeout(wait), Ok(true), "close returned on the capture thread with the flag raised");
        assert_eq!(observed.recv_timeout(wait), Ok(true), "dropping the closed stream there is harmless too");
        assert_eq!(
            observed.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Disconnected),
            "the capture thread ended"
        );
    }

    /// The trait contract the machine relies on (T9): the capture thread keeps counting buffers
    /// while no sink owns it, and `select` is what changes where the next buffer goes without
    /// reopening the device.
    #[test]
    fn a_capture_delivers_to_the_selected_sink_and_counts_frames_without_one() {
        let heard = Arc::new(Mutex::new(Vec::<f32>::new()));
        let heard_by_sink = heard.clone();
        let listener: Listener = Arc::new(move |samples: &[f32]| heard_by_sink.lock().unwrap().extend_from_slice(samples));
        let mut stream = launch(
            SinkSlot::default(),
            move |closed, ready, io| {
                let _ = ready.send(Ok(()));
                while !closed.load(Ordering::SeqCst) {
                    io.deliver(&[0.5; 160]);
                    std::thread::sleep(Duration::from_millis(2));
                }
            },
            Duration::from_secs(2),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while stream.frames() < 3 {
            assert!(Instant::now() < deadline, "frames are counted with no sink attached");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(heard.lock().unwrap().is_empty(), "nothing is delivered while the slot is empty");
        stream.select(Some(AudioSink::Listener(listener)));
        while heard.lock().unwrap().len() < 160 {
            assert!(Instant::now() < deadline, "the selected sink hears the capture");
            std::thread::sleep(Duration::from_millis(1));
        }
        stream.select(None);
        let before = stream.frames();
        while stream.frames() <= before {
            assert!(Instant::now() < deadline, "frames keep counting after the sink is detached");
            std::thread::sleep(Duration::from_millis(1));
        }
        let once_heard = heard.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(heard.lock().unwrap().len(), once_heard, "no sink means no delivery");
        stream.close();
    }

    #[test]
    fn a_detached_capture_still_counts_the_buffers_it_receives() {
        let slots = SinkSlot::default();
        let io = CaptureIo::new(slots);
        io.deliver(&[0.25; 160]);
        io.deliver(&[0.25; 160]);
        assert_eq!(io.frames.load(Ordering::Relaxed), 2, "a buffer counts whether or not anyone listens");
    }
}
