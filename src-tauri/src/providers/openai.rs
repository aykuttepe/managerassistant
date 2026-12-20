//! OpenAI Responses API istemcisi (`POST /v1/responses`).

use std::time::Duration;

use serde_json::{Value, json};

use super::Usage;
use crate::error::{AppError, AppResult};

/// Görev başına çıktı token sınırı.
const MAX_OUTPUT_TOKENS: u32 = 1_000;

pub fn request_body(model: &str, system: &str, user: &str, schema: &Value) -> Value {
    json!({
        "model": model,
        "instructions": system,
        "input": [{ "role": "user", "content": user }],
        "store": false,
        "max_output_tokens": MAX_OUTPUT_TOKENS,
        "text": {
            "format": { "type": "json_schema", "name": "step", "strict": true, "schema": schema }
        }
    })
}

pub fn parse_response(body: &Value) -> AppResult<(String, Usage)> {
    if body["status"] == "incomplete" {
        let reason = body["incomplete_details"]["reason"]
            .as_str()
            .unwrap_or("bilinmiyor");
        return Err(AppError::Provider(format!("yanıt tamamlanmadı: {reason}")));
    }
    let mut text = String::new();
    for item in body["output"].as_array().into_iter().flatten() {
        if item["type"] != "message" {
            continue;
        }
        for part in item["content"].as_array().into_iter().flatten() {
            match part["type"].as_str() {
                Some("output_text") => text.push_str(part["text"].as_str().unwrap_or_default()),
                Some("refusal") => {
                    return Err(AppError::Provider(format!(
                        "model reddetti: {}",
                        part["refusal"].as_str().unwrap_or_default()
                    )));
                }
                _ => {}
            }
        }
    }
    if text.is_empty() {
        return Err(AppError::Provider("yanıtta output_text yok".into()));
    }
    let usage = Usage {
        input_tokens: body["usage"]["input_tokens"].as_u64(),
        output_tokens: body["usage"]["output_tokens"].as_u64(),
        reasoning_chars: None,
    };
    Ok((text, usage))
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
        .post(format!("{base}/responses"))
        .timeout(timeout)
        .bearer_auth(key)
        .json(&request_body(model, system, user, schema))
        .send()
        .await?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = body["error"]["message"].as_str().unwrap_or("ayrıntı yok");
        return Err(AppError::Provider(format!("OpenAI HTTP {status}: {msg}")));
    }
    parse_response(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_uses_text_format_and_no_store() {
        let b = request_body("gpt", "s", "u", &json!({"type": "object"}));
        assert_eq!(b["text"]["format"]["type"], "json_schema");
        assert_eq!(b["store"], false);
        assert_eq!(b["instructions"], "s");
    }

    #[test]
    fn parses_output_text() {
        let body = json!({
            "status": "completed",
            "output": [
                { "type": "reasoning", "summary": [] },
                { "type": "message", "content": [{ "type": "output_text", "text": "{\"a\":1}" }] }
            ],
            "usage": { "input_tokens": 50, "output_tokens": 7 }
        });
        let (t, u) = parse_response(&body).unwrap();
        assert_eq!(t, "{\"a\":1}");
        assert_eq!(u.output_tokens, Some(7));
    }

    #[test]
    fn refusal_and_incomplete_are_errors() {
        let refusal = json!({ "status": "completed", "output": [
            { "type": "message", "content": [{ "type": "refusal", "refusal": "hayır" }] }
        ]});
        assert!(parse_response(&refusal).is_err());
        let incomplete = json!({ "status": "incomplete", "incomplete_details": { "reason": "max_output_tokens" } });
        assert!(parse_response(&incomplete).is_err());
    }
}
