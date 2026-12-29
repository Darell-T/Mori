use std::thread;

use async_channel::{Receiver, Sender};
use windows::{
    Foundation::TypedEventHandler,
    Media::SpeechRecognition::{
        SpeechContinuousRecognitionCompletedEventArgs as Completed,
        SpeechContinuousRecognitionResultGeneratedEventArgs as Generated,
        SpeechContinuousRecognitionSession, SpeechRecognitionConfidence as Confidence,
        SpeechRecognitionHypothesisGeneratedEventArgs as Hypothesis,
        SpeechRecognitionResultStatus as Status, SpeechRecognizer,
    },
    core::Result,
};

use super::{Event, FAILED};

const MICROPHONE: &str = "No microphone available or mic access is off";

fn failure(code: u32) -> &'static str {
    match code {
        0x80045509 => "Turn on speech recognition in Windows Privacy settings",
        0x80045508 | 0x80070005 | 0x80070490 => MICROPHONE,
        _ => FAILED,
    }
}

fn completed(status: Status) -> Event {
    match status {
        Status::Success | Status::UserCanceled | Status::TimeoutExceeded => Event::Stopped,
        Status::MicrophoneUnavailable => Event::Failed(MICROPHONE),
        Status::NetworkFailure => Event::Failed("Check your connection and try dictation again"),
        _ => Event::Failed(FAILED),
    }
}

fn phrase(confidence: Confidence, text: String) -> Event {
    if confidence == Confidence::Rejected || text.trim().is_empty() {
        Event::Listening
    } else {
        Event::Final(text)
    }
}

pub(super) fn start(events: Sender<Event>, stop: Receiver<()>) {
    let worker = events.clone();
    let spawned = thread::Builder::new()
        .name("dictation".into())
        .spawn(move || {
            if let Err(error) = recognize(&worker, stop) {
                let _ = worker.try_send(Event::Failed(failure(error.code().0 as u32)));
            }
        });
    if spawned.is_err() {
        let _ = events.try_send(Event::Failed(FAILED));
    }
}

fn recognize(events: &Sender<Event>, stop: Receiver<()>) -> Result<()> {
    let recognizer = SpeechRecognizer::new()?;
    let result = listen(&recognizer, events, stop);
    recognizer.Close().ok();
    result
}

fn listen(recognizer: &SpeechRecognizer, events: &Sender<Event>, stop: Receiver<()>) -> Result<()> {
    let status = recognizer.CompileConstraintsAsync()?.get()?.Status()?;
    if status != Status::Success {
        let _ = events.try_send(completed(status));
        return Ok(());
    }
    let session = recognizer.ContinuousRecognitionSession()?;
    subscribe(recognizer, &session, events)?;
    if stop.is_closed() {
        return Ok(());
    }
    session.StartAsync()?.get()?;
    let _ = events.try_send(Event::Listening);
    let _ = stop.recv_blocking();
    session.CancelAsync().and_then(|action| action.get()).ok();
    Ok(())
}

fn subscribe(
    recognizer: &SpeechRecognizer,
    session: &SpeechContinuousRecognitionSession,
    events: &Sender<Event>,
) -> Result<()> {
    recognizer.HypothesisGenerated(&on_hypothesis(events.clone()))?;
    session.ResultGenerated(&on_result(events.clone()))?;
    session.Completed(&on_completed(events.clone()))?;
    Ok(())
}

fn on_hypothesis(events: Sender<Event>) -> TypedEventHandler<SpeechRecognizer, Hypothesis> {
    TypedEventHandler::<SpeechRecognizer, Hypothesis>::new(move |_, args| {
        let text = args.ok()?.Hypothesis()?.Text()?;
        let _ = events.try_send(Event::Interim(text.to_string_lossy()));
        Ok(())
    })
}

fn on_result(
    events: Sender<Event>,
) -> TypedEventHandler<SpeechContinuousRecognitionSession, Generated> {
    TypedEventHandler::<SpeechContinuousRecognitionSession, Generated>::new(move |_, args| {
        let result = args.ok()?.Result()?;
        let event = phrase(result.Confidence()?, result.Text()?.to_string_lossy());
        let _ = events.try_send(event);
        Ok(())
    })
}

fn on_completed(
    events: Sender<Event>,
) -> TypedEventHandler<SpeechContinuousRecognitionSession, Completed> {
    TypedEventHandler::<SpeechContinuousRecognitionSession, Completed>::new(move |_, args| {
        let status = args
            .ok()
            .and_then(|args| args.Status())
            .unwrap_or(Status::Unknown);
        let _ = events.try_send(completed(status));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_nonempty_accepted_phrases_reach_the_draft() {
        assert!(matches!(
            phrase(Confidence::Rejected, "noise".into()),
            Event::Listening
        ));
        assert!(matches!(
            phrase(Confidence::High, " ".into()),
            Event::Listening
        ));
        assert!(
            matches!(phrase(Confidence::Low, "word".into()), Event::Final(text) if text == "word")
        );
    }

    #[test]
    fn speech_failures_explain_privacy_and_microphone_access() {
        assert_eq!(
            failure(0x80045509),
            "Turn on speech recognition in Windows Privacy settings"
        );
        assert_eq!(failure(0x80045508), MICROPHONE);
        assert_eq!(failure(0x80070005), MICROPHONE);
        assert_eq!(failure(0), FAILED);
        assert!(matches!(
            completed(Status::MicrophoneUnavailable),
            Event::Failed(MICROPHONE)
        ));
        assert!(matches!(completed(Status::Success), Event::Stopped));
    }
}
