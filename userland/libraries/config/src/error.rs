use std::fmt;

#[derive(Debug, Clone)]
pub enum ConfigError {
    Invalid(String),
    Parse(String),
    NotFound(String),
}

impl ConfigError {
    pub fn invalid(message: String) -> Self { Self::Invalid(message) }

    pub fn parse(message: String) -> Self { Self::Parse(message) }

    pub fn not_found(message: String) -> Self { Self::NotFound(message) }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Invalid(message) | Self::Parse(message) | Self::NotFound(message)) = self;
        f.write_str(message)
    }
}
