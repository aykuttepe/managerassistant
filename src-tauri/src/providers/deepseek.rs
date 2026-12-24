//! DeepSeek OpenAI uyumlu Chat Completions istemcisi (`https://api.deepseek.com/chat/completions`).
//! Katı `json_schema` desteklenmez, yalnızca `json_object`: şema sistem prompt'una eklenir, çıktının
//! şemaya uyduğunu her zamanki gibi yerel doğrulama denetler. Belge "json" sözcüğünün prompt'ta
//! geçmesini ve örnek biçim verilmesini ister.

use std::time::Duration;

use serde_json::{Value, json};

use super::Usage;
use super::lmstudio::parse_response;
use crate::error::{AppError, AppResult};

pub fn request_body(model: &str, system: &str, user: &str, schema: &Value) -> Value {
    let system = format!(
        "{system}\n\nÇıktı biçimi: yalnızca aşağıdaki JSON şemasına uyan tek bir json nesnesi döndür; \
         başka metin, açıklama veya kod bloğu yazma. Şema: {schema}"
    );
    json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ],
        "temperature": 0,
        "stream": false,
        // Adım önerisi kısa JSON'dur; düşünme modu (varsayılan açık) süreyi uzatır.
        "thinking": { "type": "disabled" },
        "max_tokens": 2048,
        "response_format": { "type": "json_object" }
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn complete(
    http: &reqwest::Client,
    base: &str,
    key: &str,
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
    timeout: Duration,
) -> AppResult<(String, Usage)> {
    let resp = http
        .post(format!("{base}/chat/completions"))
        .timeout(timeout)
        .bearer_auth(key)
        .json(&request_body(model, system, user, schema))
        .send()
        .await?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = body["error"]["message"].as_str().unwrap_or("ayrıntı yok");
        return Err(AppError::Provider(format!("DeepSeek HTTP {status}: {msg}")));
    }
    let (text, usage) = parse_response(&body)?;
    // Belgeye göre json_object modunda içerik yalnızca boşluk olabilir.
    if text.trim().is_empty() {
        return Err(AppError::Provider("DeepSeek boş yanıt döndürdü".into()));
    }
    Ok((text, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_uses_json_object_with_schema_in_prompt_and_no_thinking() {
        let schema = json!({"type": "object", "required": ["action"]});
        let b = request_body("deepseek-flash", "Sistem", "u", &schema);
        assert_eq!(b["response_format"]["type"], "json_object");
        assert_eq!(b["thinking"]["type"], "disabled");
        let system = b["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with("Sistem"));
        assert!(system.contains("json") && system.contains("\"required\":[\"action\"]"));
        assert_eq!(b["messages"][1]["content"], "u");
    }
}
