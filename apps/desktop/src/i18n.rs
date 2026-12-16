use crate::{I18n, PlayerWindow, collections};
use ferrodeck_core::i18n::{language, message, translate};
use slint::ComponentHandle;
use std::{fs, path::PathBuf};

const CHOICES: [&str; 4] = ["", "en", "de", "ru"];

pub fn tr<'a>(ui: &PlayerWindow, text: &'a str) -> &'a str {
    translate(&ui.global::<I18n>().get_language(), text)
}

fn apply(ui: &PlayerWindow, index: usize) {
    let code = match CHOICES[index] {
        "" => language(&sys_locale::get_locale().unwrap_or_default()),
        code => code,
    };
    let i18n = ui.global::<I18n>();
    i18n.set_selection(index as i32);
    i18n.set_language(code.into());
    collections::limits(ui);
}

pub fn bind(ui: &PlayerWindow, path: PathBuf) {
    let i18n = ui.global::<I18n>();
    i18n.on_lookup(|locale, source, value| {
        if !value.is_empty() {
            translate(&locale, &source).replace("%1", &value).into()
        } else {
            message(&locale, &source).into()
        }
    });
    let saved = fs::read_to_string(&path).unwrap_or_default();
    apply(
        ui,
        CHOICES.iter().position(|&s| s == saved.trim()).unwrap_or(0),
    );
    let weak = ui.as_weak();
    i18n.on_choose(move |index| {
        let index = index as usize;
        let (Some(ui), Some(code)) = (weak.upgrade(), CHOICES.get(index)) else {
            return;
        };
        apply(&ui, index);
        if fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| fs::write(&path, code))
            .is_err()
        {
            ui.set_message("Could not save your language preference.".into());
        }
    });
}
