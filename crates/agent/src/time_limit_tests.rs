use super::*;

fn at(notes: &TimeNotes, secs: u64) -> Instant {
    notes.started + Duration::from_secs(secs)
}

#[test]
fn notes_come_once_per_mark_and_the_last_one_says_stop() {
    let mut notes = TimeNotes::new(Instant::now(), Duration::from_secs(100));
    // A few milliseconds in, the model still reads the limit it was given.
    let first = notes
        .due(notes.started + Duration::from_millis(4))
        .expect("opening note");
    assert!(first.contains("ends in 100 s"), "{first}");
    assert_eq!(notes.due(at(&notes, 49)), None);
    let half = notes.due(at(&notes, 50)).expect("half");
    assert!(
        half.contains("50 s left") && half.contains("go on"),
        "{half}"
    );
    assert_eq!(notes.due(at(&notes, 60)), None);
    // One long step passed two marks: one note.
    let last = notes.due(at(&notes, 92)).expect("last");
    assert!(last.contains("8 s left") && last.contains("stop"), "{last}");
    assert_eq!(notes.due(at(&notes, 99)), None);
}

#[test]
fn stopped_note_names_the_limit_and_the_flag() {
    let note = stopped_note(Duration::from_secs(90));
    assert!(
        note.contains("(90 s)") && note.contains("--time-limit"),
        "{note}"
    );
}
