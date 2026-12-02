use super::*;

pub(super) fn handle(app: &mut AppState, key: KeyEvent, plain: bool) -> Vec<Effect> {
    let action = match key.code {
        KeyCode::Up | KeyCode::Down
            if app.input_mode == InputMode::HandoffDelivery
                && key.modifiers == KeyModifiers::NONE =>
        {
            app.move_handoff_picker(if key.code == KeyCode::Up { -1 } else { 1 });
            return vec![];
        }
        KeyCode::Tab if plain && app.input_mode == InputMode::HandoffDelivery => {
            app.toggle_handoff_advanced();
            return vec![];
        }
        KeyCode::Esc => Action::CancelInput,
        KeyCode::Enter if plain => Action::CommitInput,
        KeyCode::Backspace => Action::InputBackspace,
        KeyCode::Char(character)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) =>
        {
            Action::InputChar(character)
        }
        _ => return vec![],
    };
    reduce(app, action)
}
