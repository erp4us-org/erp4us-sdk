//! Read operator configuration without retaining input in errors.

use std::{env, error::Error, fmt, str::FromStr};

/// The variable name must be a static, valid environment key, never user input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    Invalid(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(key) => write!(formatter, "{key} is required"),
            Self::Invalid(key) => write!(formatter, "{key} is invalid"),
        }
    }
}

impl Error for ConfigError {}

/// Read a required nonempty Unicode value, preserving whitespace.
pub fn required(key: &'static str) -> Result<String, ConfigError> {
    parse(key)
}

/// Parse a required value. Neither the value nor the parser error is retained on failure.
pub fn parse<T: FromStr>(key: &'static str) -> Result<T, ConfigError> {
    parse_value(key, env::var(key))?.ok_or(ConfigError::Missing(key))
}

/// Use the typed default only when the variable is absent.
pub fn parse_or<T: FromStr>(key: &'static str, default: T) -> Result<T, ConfigError> {
    Ok(parse_value(key, env::var(key))?.unwrap_or(default))
}

fn parse_value<T: FromStr>(
    key: &'static str,
    value: Result<String, env::VarError>,
) -> Result<Option<T>, ConfigError> {
    match value {
        Err(env::VarError::NotPresent) => Ok(None),
        Ok(value) if !value.is_empty() => value
            .parse()
            .map(Some)
            .map_err(|_| ConfigError::Invalid(key)),
        _ => Err(ConfigError::Invalid(key)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_and_invalid_values_are_distinct() {
        const KEY: &str = "SDK_RUNTIME_TEST_PORT";
        assert_eq!(
            parse_value::<u16>(KEY, Err(env::VarError::NotPresent)),
            Ok(None)
        );
        assert_eq!(parse_value(KEY, Ok("8080".into())), Ok(Some(8080u16)));
        assert_eq!(
            parse_value::<u16>(KEY, Ok(String::new())),
            Err(ConfigError::Invalid(KEY))
        );
        assert_eq!(
            parse_value::<String>(KEY, Err(env::VarError::NotUnicode("fixture".into()))),
            Err(ConfigError::Invalid(KEY))
        );
    }

    #[test]
    fn parser_can_return_the_input_without_exposing_it_in_config_error() {
        struct Setting;
        impl FromStr for Setting {
            type Err = String;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Err(value.to_owned())
            }
        }

        const KEY: &str = "SDK_RUNTIME_TEST_SETTING";
        let Err(error) = parse_value::<Setting>(KEY, Ok("synthetic-secret".into())) else {
            panic!("invalid setting was accepted");
        };
        assert_eq!(error, ConfigError::Invalid(KEY));
        assert_eq!(error.to_string(), "SDK_RUNTIME_TEST_SETTING is invalid");
        assert_eq!(
            format!("{error:?}"),
            "Invalid(\"SDK_RUNTIME_TEST_SETTING\")"
        );
        assert!(error.source().is_none());
    }
}
