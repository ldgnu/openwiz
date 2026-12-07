//! Mapeo de teclas a acciones de la TUI.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Modo de entrada actual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMode {
    Normal,
    Filter,
    Help,
    Temp,
    Color,
    Scenes,
    Rename,
    Discover,
}

/// Acción semántica producida por una tecla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Quit,
    ToggleHelp,
    FocusNext,
    FocusPrev,
    Up,
    Down,
    Home,
    End,
    TogglePower,
    BrightnessDown,
    BrightnessUp,
    Color,
    TempMode,
    Scene,
    Preset(u8),
    CycleTarget,
    TargetAll,
    Discover,
    Rename,
    StartFilter,
    Hide,
    Flash,
    Log,
    TempDown(u16),
    TempUp(u16),
    Text(char),
    Backspace,
    FilterApply,
    FilterCancel,
    ExitTemp,
    ModalConfirm,
    ModalCancel,
    ModalLeft,
    ModalRight,
    ModalUp,
    ModalDown,
    ModalAdjust(i32),
    ModalChannelNext,
    ModalChannelPrev,
    ModalReset,
    ModalAdd,
    ModalAddAll,
    Noop,
}

pub fn map_key(key: KeyEvent, mode: UiMode) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Action::Quit;
    }
    match mode {
        UiMode::Filter => match key.code {
            KeyCode::Esc => Action::FilterCancel,
            KeyCode::Enter => Action::FilterApply,
            KeyCode::Backspace => Action::Backspace,
            KeyCode::Char(character) if !character.is_control() => Action::Text(character),
            _ => Action::Noop,
        },
        UiMode::Help => match key.code {
            KeyCode::Char('?') | KeyCode::Esc => Action::ToggleHelp,
            _ => Action::Noop,
        },
        UiMode::Temp => match key.code {
            KeyCode::Esc => Action::ExitTemp,
            KeyCode::Left => Action::TempDown(step(&key)),
            KeyCode::Right => Action::TempUp(step(&key)),
            _ => Action::Noop,
        },
        UiMode::Color => match key.code {
            KeyCode::Esc => Action::ModalCancel,
            KeyCode::Enter => Action::ModalConfirm,
            KeyCode::Char('j') | KeyCode::Down => Action::ModalChannelNext,
            KeyCode::Char('k') | KeyCode::Up => Action::ModalChannelPrev,
            KeyCode::Char('h') | KeyCode::Left => Action::ModalAdjust(-step_small(&key)),
            KeyCode::Char('l') | KeyCode::Right => Action::ModalAdjust(step_small(&key)),
            KeyCode::Char('r') => Action::ModalReset,
            _ => Action::Noop,
        },
        UiMode::Scenes => match key.code {
            KeyCode::Esc => Action::ModalCancel,
            KeyCode::Enter => Action::ModalConfirm,
            KeyCode::Char('h') | KeyCode::Left => Action::ModalLeft,
            KeyCode::Char('l') | KeyCode::Right => Action::ModalRight,
            KeyCode::Char('j') | KeyCode::Down => Action::ModalDown,
            KeyCode::Char('k') | KeyCode::Up => Action::ModalUp,
            _ => Action::Noop,
        },
        UiMode::Rename => match key.code {
            KeyCode::Esc => Action::ModalCancel,
            KeyCode::Enter => Action::ModalConfirm,
            KeyCode::Backspace => Action::Backspace,
            KeyCode::Char(character) if !character.is_control() => Action::Text(character),
            _ => Action::Noop,
        },
        UiMode::Discover => match key.code {
            KeyCode::Esc => Action::ModalCancel,
            KeyCode::Enter => Action::ModalConfirm,
            KeyCode::Char('j') | KeyCode::Down => Action::ModalDown,
            KeyCode::Char('k') | KeyCode::Up => Action::ModalUp,
            KeyCode::Char('a') => Action::ModalAdd,
            KeyCode::Char('A') => Action::ModalAddAll,
            _ => Action::Noop,
        },
        UiMode::Normal => match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Action::Quit,
            KeyCode::Char('q') => Action::Quit,
            KeyCode::Char('?') => Action::ToggleHelp,
            KeyCode::Tab => Action::FocusNext,
            KeyCode::BackTab => Action::FocusPrev,
            KeyCode::Char('j') | KeyCode::Down => Action::Down,
            KeyCode::Char('k') | KeyCode::Up => Action::Up,
            KeyCode::Home => Action::Home,
            KeyCode::End => Action::End,
            KeyCode::Char(' ') => Action::TogglePower,
            KeyCode::Left => Action::BrightnessDown,
            KeyCode::Right => Action::BrightnessUp,
            KeyCode::Char('c') => Action::Color,
            KeyCode::Char('t') => Action::TempMode,
            KeyCode::Char('s') => Action::Scene,
            KeyCode::Char(character @ '1'..='9') => Action::Preset(character as u8 - b'0'),
            KeyCode::Char('g') => Action::CycleTarget,
            KeyCode::Char('a') => Action::TargetAll,
            KeyCode::Char('d') => Action::Discover,
            KeyCode::Char('r') => Action::Rename,
            KeyCode::Char('/') => Action::StartFilter,
            KeyCode::Char('h') => Action::Hide,
            KeyCode::Char('f') => Action::Flash,
            KeyCode::Char('l') => Action::Log,
            KeyCode::Esc => Action::Noop,
            _ => Action::Noop,
        },
    }
}

fn step(key: &KeyEvent) -> u16 {
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        500
    } else {
        100
    }
}

fn step_small(key: &KeyEvent) -> i32 {
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        10
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn normal_mapping_contract() {
        assert_eq!(
            map_key(key(KeyCode::Char('q')), UiMode::Normal),
            Action::Quit
        );
        assert_eq!(
            map_key(key(KeyCode::Char('?')), UiMode::Normal),
            Action::ToggleHelp
        );
        assert_eq!(
            map_key(key(KeyCode::Tab), UiMode::Normal),
            Action::FocusNext
        );
        assert_eq!(
            map_key(key(KeyCode::BackTab), UiMode::Normal),
            Action::FocusPrev
        );
        assert_eq!(
            map_key(key(KeyCode::Char('j')), UiMode::Normal),
            Action::Down
        );
        assert_eq!(map_key(key(KeyCode::Char('k')), UiMode::Normal), Action::Up);
        assert_eq!(
            map_key(key(KeyCode::Char(' ')), UiMode::Normal),
            Action::TogglePower
        );
        assert_eq!(
            map_key(key(KeyCode::Left), UiMode::Normal),
            Action::BrightnessDown
        );
        assert_eq!(
            map_key(key(KeyCode::Right), UiMode::Normal),
            Action::BrightnessUp
        );
        assert_eq!(
            map_key(key(KeyCode::Char('c')), UiMode::Normal),
            Action::Color
        );
        assert_eq!(
            map_key(key(KeyCode::Char('t')), UiMode::Normal),
            Action::TempMode
        );
        assert_eq!(
            map_key(key(KeyCode::Char('s')), UiMode::Normal),
            Action::Scene
        );
        for number in 1..=9 {
            assert_eq!(
                map_key(
                    key(KeyCode::Char(char::from_digit(number, 10).unwrap())),
                    UiMode::Normal
                ),
                Action::Preset(number as u8)
            );
        }
        assert_eq!(
            map_key(key(KeyCode::Char('g')), UiMode::Normal),
            Action::CycleTarget
        );
        assert_eq!(
            map_key(key(KeyCode::Char('a')), UiMode::Normal),
            Action::TargetAll
        );
        assert_eq!(
            map_key(key(KeyCode::Char('/')), UiMode::Normal),
            Action::StartFilter
        );
        assert_eq!(
            map_key(key(KeyCode::Char('y')), UiMode::Normal),
            Action::Noop
        );
        assert_eq!(
            map_key(key(KeyCode::Char('Y')), UiMode::Normal),
            Action::Noop
        );
    }

    #[test]
    fn filter_mode_consumes_q() {
        assert_eq!(
            map_key(key(KeyCode::Char('q')), UiMode::Filter),
            Action::Text('q')
        );
        assert_eq!(
            map_key(key(KeyCode::Enter), UiMode::Filter),
            Action::FilterApply
        );
        assert_eq!(
            map_key(key(KeyCode::Esc), UiMode::Filter),
            Action::FilterCancel
        );
        assert_eq!(
            map_key(key(KeyCode::Backspace), UiMode::Filter),
            Action::Backspace
        );
    }

    #[test]
    fn help_and_temp_modes() {
        assert_eq!(
            map_key(key(KeyCode::Char('?')), UiMode::Help),
            Action::ToggleHelp
        );
        assert_eq!(map_key(key(KeyCode::Esc), UiMode::Help), Action::ToggleHelp);
        assert_eq!(map_key(key(KeyCode::Esc), UiMode::Temp), Action::ExitTemp);
        assert_eq!(
            map_key(key(KeyCode::Left), UiMode::Temp),
            Action::TempDown(100)
        );
        let shifted = KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT);
        assert_eq!(map_key(shifted, UiMode::Temp), Action::TempUp(500));
    }
    #[test]
    fn modals_do_not_quit_with_q_and_esc_cancels() {
        for mode in [
            UiMode::Color,
            UiMode::Scenes,
            UiMode::Rename,
            UiMode::Discover,
        ] {
            assert_ne!(map_key(key(KeyCode::Char('q')), mode), Action::Quit);
            assert_eq!(map_key(key(KeyCode::Esc), mode), Action::ModalCancel);
        }
        assert_eq!(
            map_key(key(KeyCode::Char('h')), UiMode::Color),
            Action::ModalAdjust(-1)
        );
        let shifted = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::SHIFT);
        assert_eq!(map_key(shifted, UiMode::Color), Action::ModalAdjust(10));
        assert_eq!(
            map_key(key(KeyCode::Char('j')), UiMode::Color),
            Action::ModalChannelNext
        );
        assert_eq!(
            map_key(key(KeyCode::Char('h')), UiMode::Scenes),
            Action::ModalLeft
        );
        assert_eq!(
            map_key(key(KeyCode::Char('q')), UiMode::Rename),
            Action::Text('q')
        );
        assert_eq!(
            map_key(key(KeyCode::Char('A')), UiMode::Discover),
            Action::ModalAddAll
        );
    }
}
