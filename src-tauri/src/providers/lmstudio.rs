//! LM Studio OpenAI uyumlu Chat Completions istemcisi (`/v1/chat/completions`).

use std::time::Duration;

use serde_json::{Value, json};

use super::Usage;
use crate::error::{AppError, AppResult};

pub fn request_body(model: &str, system: &str, user: &str, schema: &Value) -> Value {
    json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ],
        "temperature": 0,
        "stream": false,
        // Adım önerisi birebir alıntıdır; doğruluğu yerel doğrulama sağlar. Thinking çıktısı
        // süreyi ~3 kat uzatıyordu (Gemma 4 E2B: 459 -> 36 token). Desteklemeyen model yok sayar.
        "reasoning_effort": "none",
        "response_format": {
            "type": "json_schema",
            "json_schema": { "name": "step", "strict": true, "schema": schema }
        }
    })
}

/// Pencere görüntüsünü satır listesine çeviren istek.
pub fn image_body(model: &str, system: &str, png: &[u8]) -> Value {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["lines"],
        "properties": { "lines": { "type": "array", "items": { "type": "string" } } }
    });
    let mut body = request_body(model, system, "", &schema);
    body["messages"][1]["content"] = json!([
        { "type": "text", "text": "Bu penceredeki metni aktar." },
        { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{data}") } }
    ]);
    body["max_tokens"] = json!(1500);
    body
}

pub fn parse_response(body: &Value) -> AppResult<(String, Usage)> {
    let choice = &body["choices"][0];
    if choice["finish_reason"] == "length" {
        return Err(AppError::Provider(
            "model yanıtı uzunluk sınırında kesildi".into(),
        ));
    }
    let text = choice["message"]["content"]
        .as_str()
        .ok_or_else(|| AppError::Provider("yanıtta message.content yok".into()))?
        .to_string();
    let usage = Usage {
        input_tokens: body["usage"]["prompt_tokens"].as_u64(),
        output_tokens: body["usage"]["completion_tokens"].as_u64(),
        reasoning_chars: Some(
            choice["message"]["reasoning_content"]
                .as_str()
                .map_or(0, |r| r.chars().count() as u64),
        ),
    };
    Ok((text, usage))
}

#[allow(clippy::too_many_arguments)]
pub async fn complete(
    http: &reqwest::Client,
    base: &str,
    key: Option<&str>,
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
    timeout: Duration,
) -> AppResult<(String, Usage)> {
    let body = request_body(model, system, user, schema);
    send(http, base, key, &body, timeout).await
}

pub async fn send(
    http: &reqwest::Client,
    base: &str,
    key: Option<&str>,
    body: &Value,
    timeout: Duration,
) -> AppResult<(String, Usage)> {
    let mut req = http
        .post(format!("{base}/chat/completions"))
        .timeout(timeout)
        .json(body);
    if let Some(k) = key {
        req = req.bearer_auth(k);
    }
    let resp = req.send().await?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = body["error"]["message"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("ayrıntı yok");
        return Err(AppError::Provider(format!(
            "LM Studio HTTP {status}: {msg}"
        )));
    }
    parse_response(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_uses_json_schema_response_format() {
        let b = request_body("qwen", "s", "u", &json!({"type": "object"}));
        assert_eq!(b["response_format"]["type"], "json_schema");
        assert_eq!(b["response_format"]["json_schema"]["strict"], true);
        assert_eq!(b["stream"], false);
        assert_eq!(b["reasoning_effort"], "none");
    }

    #[test]
    fn parses_content_and_usage() {
        let body = json!({
            "choices": [{ "message": { "content": "{}" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 3 }
        });
        let (t, u) = parse_response(&body).unwrap();
        assert_eq!(t, "{}");
        assert_eq!(u.input_tokens, Some(10));
    }

    #[test]
    fn length_cut_is_error() {
        let body =
            json!({ "choices": [{ "message": { "content": "{" }, "finish_reason": "length" }] });
        assert!(parse_response(&body).is_err());
    }
}
