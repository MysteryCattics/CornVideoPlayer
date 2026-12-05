use clap::{
    error::{ContextKind, ErrorKind},
    ValueEnum,
};
use std::{env, ffi::OsString};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Language {
    Ru,
    Uk,
    En,
}

impl Language {
    pub fn select(args: &[OsString]) -> Self {
        let mut args = args.iter().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--" {
                break;
            }
            let value = if arg == "--lang" {
                args.next().and_then(|value| value.to_str())
            } else {
                arg.to_str().and_then(|value| value.strip_prefix("--lang="))
            };
            if let Some(language) = value.and_then(|value| Self::from_str(value, false).ok()) {
                return language;
            }
        }
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|name| env::var(name).ok().filter(|value| !value.is_empty()))
            .map_or(Self::En, |locale| {
                match locale.split(['_', '-', '.', '@']).next() {
                    Some("ru") => Self::Ru,
                    Some("uk") => Self::Uk,
                    _ => Self::En,
                }
            })
    }

    pub fn text(self, ru: &'static str, uk: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Ru => ru,
            Self::Uk => uk,
            Self::En => en,
        }
    }

    pub fn print_argument_error(self, error: &clap::Error) {
        match error.kind() {
            ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                let _ = error.print();
            }
            kind => {
                let text = match kind {
                    ErrorKind::UnknownArgument => self.text(
                        "Неизвестный аргумент",
                        "Невідомий аргумент",
                        "Unknown argument",
                    ),
                    ErrorKind::InvalidValue => self.text(
                        "Недопустимое значение",
                        "Неприпустиме значення",
                        "Invalid value",
                    ),
                    ErrorKind::ArgumentConflict => self.text(
                        "Конфликт аргументов или повторный аргумент",
                        "Конфлікт аргументів або повторний аргумент",
                        "Conflicting or repeated argument",
                    ),
                    ErrorKind::TooFewValues
                    | ErrorKind::WrongNumberOfValues
                    | ErrorKind::NoEquals => self.text(
                        "Укажите значение аргумента",
                        "Укажіть значення аргументу",
                        "Provide a value for the argument",
                    ),
                    _ => self.text(
                        "Не удалось обработать аргументы",
                        "Не вдалося обробити аргументи",
                        "Could not parse arguments",
                    ),
                };
                let detail = [ContextKind::InvalidArg, ContextKind::InvalidValue]
                    .into_iter()
                    .filter_map(|kind| error.get(kind))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                let prefix = self.text("Ошибка", "Помилка", "Error");
                if detail.is_empty() {
                    eprintln!("{prefix}: {text}");
                } else {
                    eprintln!("{prefix}: {text}: {detail}");
                }
                eprintln!(
                    "{}",
                    self.text(
                        "Справка: cvp --help",
                        "Довідка: cvp --help",
                        "For help, run cvp --help",
                    )
                );
            }
        }
    }

    pub fn format_error(self, error: &anyhow::Error) -> String {
        use crate::FormatError::*;
        match error.downcast_ref::<crate::FormatError>() {
            Some(TruncatedV1) => self
                .text(
                    "Обрезанный файл CRN v1",
                    "Обрізаний файл CRN v1",
                    "Truncated CRN v1 file",
                )
                .into(),
            Some(TruncatedV2) => self
                .text(
                    "Обрезанный файл CRN v2",
                    "Обрізаний файл CRN v2",
                    "Truncated CRN v2 file",
                )
                .into(),
            Some(Authentication) => self
                .text(
                    "Неверный пароль или повреждённый файл CRN v2",
                    "Неправильний пароль або пошкоджений файл CRN v2",
                    "Incorrect password or corrupt CRN v2 file",
                )
                .into(),
            Some(LegacyVariant) => self
                .text(
                    "Неизвестный вариант CRN v1",
                    "Невідомий варіант CRN v1",
                    "Unknown CRN v1 variant",
                )
                .into(),
            Some(UnknownHeader) => self
                .text(
                    "Неизвестный заголовок CRN",
                    "Невідомий заголовок CRN",
                    "Unknown CRN header",
                )
                .into(),
            Some(InvalidEntry) => self
                .text(
                    "Некорректное имя в плейлисте",
                    "Некоректна назва в списку відтворення",
                    "Invalid playlist entry name",
                )
                .into(),
            Some(MissingMember(name)) => format!(
                "{} {name}",
                self.text("В архиве нет", "В архіві немає", "Missing archive member")
            ),
            None => {
                use std::io::ErrorKind;
                let description =
                    error
                        .downcast_ref::<std::io::Error>()
                        .and_then(|source| match source.kind() {
                            ErrorKind::NotFound => Some(self.text(
                                "Файл или папка не найдены",
                                "Файл або теку не знайдено",
                                "File or directory not found",
                            )),
                            ErrorKind::PermissionDenied => Some(self.text(
                                "Доступ запрещён",
                                "Доступ заборонено",
                                "Permission denied",
                            )),
                            _ => None,
                        });
                match description {
                    Some(text) => format!("{text} ({error:#})"),
                    None => format!("{error:#}"),
                }
            }
        }
    }
}
