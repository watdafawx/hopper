//! How an open settings form follows the saved copy it was loaded from.
//!
//! A form keeps what it last took from the saved copy (`base`). When the
//! saved copy changes under it (a group's sync, a Minecraft change from
//! somewhere else), each field is one of: untouched by the player, so it
//! takes the new value at once; edited by the player, so the edit stays and
//! the new value is offered; or already the same.

/// What a field does when the saved copy's value moved on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing to do: the saved copy didn't change, or the form already shows it.
    Same,
    /// The player hasn't touched the field: show the new value.
    Take,
    /// The player edited the field: keep it, offer the new value.
    Clash,
}

/// `base` is what the form last took from the saved copy, `saved` is the
/// saved copy now, `form` is what the form shows.
pub fn step<T: PartialEq + ?Sized>(base: &T, saved: &T, form: &T) -> Step {
    if saved == base || form == saved {
        Step::Same
    } else if form == base {
        Step::Take
    } else {
        Step::Clash
    }
}

/// The quiet line under a field that took a change: "Updated by Mia".
/// `by` is who changed it (None: it came from somewhere else; an empty name
/// is a friend whose name isn't known).
pub fn updated_note(by: Option<&str>) -> String {
    match by {
        Some(n) if !n.trim().is_empty() => format!("Updated by {}", n.trim()),
        Some(_) => "Updated by a friend".to_string(),
        None => "Updated elsewhere".to_string(),
    }
}

/// The line over a field that kept the player's edit while a change came
/// in: "Mia changed these arguments." `what` reads after "changed".
pub fn changed_note(what: &str, by: Option<&str>) -> String {
    match by {
        Some(n) if !n.trim().is_empty() => format!("{} changed {what}.", n.trim()),
        Some(_) => format!("A friend changed {what}."),
        None => {
            let mut c = what.chars();
            let first = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
            format!("{first}{} changed elsewhere.", c.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_untouched_field_takes_the_new_value() {
        assert_eq!(step("old", "new", "old"), Step::Take);
    }

    #[test]
    fn an_edited_field_keeps_the_edit() {
        assert_eq!(step("old", "new", "mine"), Step::Clash);
    }

    #[test]
    fn nothing_moved_or_the_form_already_shows_it() {
        assert_eq!(step("old", "old", "mine"), Step::Same);
        assert_eq!(step("old", "new", "new"), Step::Same);
    }

    #[test]
    fn a_save_then_an_incoming_change_is_taken_not_mistaken_for_an_edit() {
        // The player saved X over O (the form's base moves to X with the save),
        // then Mia's Y lands: the form shows X, which is the base.
        assert_eq!(step("X", "Y", "X"), Step::Take);
    }

    #[test]
    fn the_notes_name_who_changed_it() {
        assert_eq!(updated_note(Some("Zoe")), "Updated by Zoe");
        assert_eq!(updated_note(Some("")), "Updated by a friend");
        assert_eq!(updated_note(None), "Updated elsewhere");
        assert_eq!(changed_note("these arguments", Some("Zoe")), "Zoe changed these arguments.");
        assert_eq!(changed_note("these arguments", Some(" ")), "A friend changed these arguments.");
        assert_eq!(changed_note("these arguments", None), "These arguments changed elsewhere.");
    }
}
