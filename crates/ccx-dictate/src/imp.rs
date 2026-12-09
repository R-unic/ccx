use super::Event;
use async_channel::Sender;
use std::sync::mpsc;
use windows::Foundation::TypedEventHandler;
use windows::Media::SpeechRecognition::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// HRESULT when the "Online speech recognition" privacy setting is off.
const PRIVACY_DECLINED: i32 = 0x8004_5509_u32 as i32;
/// HRESULT when no microphone is available or access is denied.
const ACCESS_DENIED: i32 = 0x8007_0005_u32 as i32;

pub struct Dictation {
    stop: mpsc::Sender<()>,
}

impl Dictation {
    /// Open the microphone and start recognising. Errors only for setup that fails before the thread is spawned;
    /// everything after that is reported as `Event::Failed`.
    pub fn start(tx: Sender<Event>) -> Result<Self, String> {
        let (stop, stop_rx) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("ccx-dictate".into())
            .spawn(move || {
                let end = match run(&tx, &stop_rx) {
                    Ok(()) => Event::Stopped,
                    Err(e) => Event::Failed(friendly(&e)),
                };
                let _ = tx.send_blocking(end);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { stop })
    }

    pub fn stop(self) {
        let _ = self.stop.send(());
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

fn friendly(e: &windows::core::Error) -> String {
    match e.code().0 {
        PRIVACY_DECLINED => "Turn on Online speech recognition in Windows Settings > Privacy & security > Speech".into(),
        ACCESS_DENIED => "Microphone access is blocked: allow it in Windows Settings > Privacy & security > Microphone".into(),
        _ => format!("Dictation failed: {}", e.message()),
    }
}

fn run(tx: &Sender<Event>, stop_rx: &mpsc::Receiver<()>) -> windows::core::Result<()> {
    // Already-initialised (S_FALSE / RPC_E_CHANGED_MODE) is fine; the WinRT calls below work on either apartment.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let rec = SpeechRecognizer::new()?;
    let topic = SpeechRecognitionTopicConstraint::Create(SpeechRecognitionScenario::Dictation, &"dictation".into())?;
    rec.Constraints()?.Append(&topic)?;
    let compiled = rec.CompileConstraintsAsync()?.get()?;
    if compiled.Status()? != SpeechRecognitionResultStatus::Success {
        return Err(windows::core::Error::new(windows::core::HRESULT(PRIVACY_DECLINED), "speech constraints failed to compile"));
    }

    let t = tx.clone();
    rec.HypothesisGenerated(&TypedEventHandler::<SpeechRecognizer, SpeechRecognitionHypothesisGeneratedEventArgs>::new(move |_, args| {
        if let Some(a) = args.as_ref() {
            let text = a.Hypothesis()?.Text()?.to_string();
            let _ = t.try_send(Event::Partial(text));
        }
        Ok(())
    }))?;

    let session = rec.ContinuousRecognitionSession()?;
    let t = tx.clone();
    session.ResultGenerated(&TypedEventHandler::<SpeechContinuousRecognitionSession, SpeechContinuousRecognitionResultGeneratedEventArgs>::new(
        move |_, args| {
            if let Some(a) = args.as_ref() {
                let r = a.Result()?;
                if r.Confidence()? != SpeechRecognitionConfidence::Rejected {
                    let text = r.Text()?.to_string();
                    if !text.trim().is_empty() {
                        let _ = t.try_send(Event::Final(text));
                    }
                }
            }
            Ok(())
        },
    ))?;
    // The engine ends a session after long silence; surface that so the UI can reset.
    let (done_tx, done_rx) = mpsc::channel::<SpeechRecognitionResultStatus>();
    session.Completed(&TypedEventHandler::<SpeechContinuousRecognitionSession, SpeechContinuousRecognitionCompletedEventArgs>::new(move |_, args| {
        let status = args.as_ref().and_then(|a| a.Status().ok()).unwrap_or(SpeechRecognitionResultStatus::Success);
        let _ = done_tx.send(status);
        Ok(())
    }))?;
    // Say why nothing is being heard (muted mic, too quiet, noise) instead of sitting silently on "Listening".
    let t = tx.clone();
    rec.RecognitionQualityDegrading(&TypedEventHandler::<SpeechRecognizer, SpeechRecognitionQualityDegradingEventArgs>::new(move |_, args| {
        if let Some(a) = args.as_ref() {
            let msg = match a.Problem()? {
                SpeechRecognitionAudioProblem::NoSignal => "No sound from the microphone: check it is not muted and is the default input device",
                SpeechRecognitionAudioProblem::TooQuiet => "Microphone is too quiet",
                SpeechRecognitionAudioProblem::TooLoud => "Microphone is too loud",
                SpeechRecognitionAudioProblem::TooNoisy => "Too much background noise",
                SpeechRecognitionAudioProblem::TooFast => "Speaking too fast",
                SpeechRecognitionAudioProblem::TooSlow => "Speaking too slowly",
                _ => return Ok(()),
            };
            let _ = t.try_send(Event::Notice(msg.into()));
        }
        Ok(())
    }))?;

    session.StartAsync()?.get()?;
    let _ = tx.try_send(Event::Listening);

    loop {
        if stop_rx.recv_timeout(std::time::Duration::from_millis(150)).is_ok() || matches!(stop_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
            break;
        }
        if let Ok(status) = done_rx.try_recv() {
            return match status {
                SpeechRecognitionResultStatus::Success | SpeechRecognitionResultStatus::UserCanceled => Ok(()),
                SpeechRecognitionResultStatus::TimeoutExceeded => Err(windows::core::Error::new(windows::core::HRESULT(0x8000_4005_u32 as i32), "no speech heard for a while")),
                other => Err(windows::core::Error::new(windows::core::HRESULT(0x8000_4005_u32 as i32), format!("speech engine stopped ({other:?})"))),
            };
        }
    }
    let _ = session.StopAsync().and_then(|op| op.get());
    Ok(())
}
