use serde::ser::SerializeStruct;

/// Arayüze dönen tüm hatalar. Mesajlar Türkçe, `kind` makine tarafından okunur.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Platform hatası: {0}")]
    Platform(String),
    #[error("Sağlayıcı hatası: {0}")]
    Provider(String),
    #[error("İzin reddedildi: {0}")]
    Policy(String),
    #[error("Yapılandırma hatası: {0}")]
    Config(String),
    #[error("Bulunamadı: {0}")]
    NotFound(String),
    #[error("Görev iptal edildi")]
    Cancelled,
    #[error("Kullanıcı müdahalesiyle durduruldu")]
    Interrupted,
    #[error("Zaman aşımı: {0}")]
    Timeout(String),
    #[error("Meşgul: {0}")]
    Busy(String),
}

impl AppError {
    pub fn kind(&self) -> &'static str {
        match self {
            AppError::Platform(_) => "platform",
            AppError::Provider(_) => "provider",
            AppError::Policy(_) => "policy",
            AppError::Config(_) => "config",
            AppError::NotFound(_) => "not_found",
            AppError::Cancelled => "cancelled",
            AppError::Interrupted => "interrupted",
            AppError::Timeout(_) => "timeout",
            AppError::Busy(_) => "busy",
        }
    }
}

impl serde::Serialize for AppError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("AppError", 2)?;
        s.serialize_field("kind", self.kind())?;
        s.serialize_field("message", &self.to_string())?;
        s.end()
    }
}

impl From<reqwest::Error> for AppError {
    fn from(e: reqwest::Error) -> Self {
        // reqwest hata metni URL içerebilir; anahtar URL'de taşınmadığı için güvenli.
        if e.is_timeout() {
            AppError::Timeout(e.to_string())
        } else {
            AppError::Provider(e.to_string())
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;
