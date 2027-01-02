/// OpenAI-compatible LLM provider.
/// Works with OpenAI, xAI (Grok), DeepSeek, OpenRouter, and other
/// OpenAI-compatible APIs.
use serde_json::Value;
use whycodes_core::types::{LlmRequest, LlmResponse};

use crate::provider::{LlmProvider, ProviderResponseFuture, ProviderStreamFuture};

pub struct OpenAiProvider {
    name: String,
    chat_url: String,
    /// `extra_body` from config, merged into every request body.
    extra_body: std::collections::HashMap<String, Value>,
}

impl OpenAiProvider {
    pub fn new() -> Self {
        Self::from_base(None)
    }

    pub fn from_config(config: &whycodes_core::types::ProviderConfig) -> Self {
        let mut provider =
            Self::from_base(config.base_url.as_deref().or(config.api_base.as_deref()));
        provider.extra_body = config.extra.clone();
        provider
    }

    pub fn from_base(base: Option<&str>) -> Self {
        Self {
            name: "openai".to_string(),
            chat_url: match base.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => super::custom::normalize_chat_completions_url(raw),
                None => "https://api.openai.com/v1/chat/completions".to_string(),
            },
            extra_body: Default::default(),
        }
    }

    pub fn build_body(&self, request: &LlmRequest, model: &str) -> Value {
        let mut body = crate::openai_compat::chat_completions_body(
            request,
            model,
            self.convert_messages(request),
        );
        if self.is_openai() {
            crate::openai_compat::insert_cache_session(&mut body, "prompt_cache_key", request);
        }
        crate::openai_compat::apply_extra_body(&mut body, &self.extra_body);
        body
    }

    /// Whether requests go to OpenAI itself. A compatible server behind
    /// another base URL may reject body fields it does not know.
    fn is_openai(&self) -> bool {
        self.chat_url.starts_with("https://api.openai.com/")
    }

    /// The chat POST for `request`, without its body.
    fn post(&self, request: &LlmRequest, api_key: &str) -> reqwest::RequestBuilder {
        let req = openai_post(&self.chat_url, api_key);
        if self.is_openai() {
            return req;
        }
        crate::openai_compat::cache_session_header(
            req,
            crate::openai_compat::SESSION_HEADER,
            request,
        )
    }

    fn convert_messages(&self, request: &LlmRequest) -> Vec<Value> {
        crate::openai_compat::convert_messages(request)
    }
}

fn openai_post(url: &str, api_key: &str) -> reqwest::RequestBuilder {
    let req = crate::client_identity::post(url);
    let key = api_key.trim();
    if key.is_empty() {
        req
    } else {
        req.header("Authorization", format!("Bearer {key}"))
    }
}

impl LlmProvider for OpenAiProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn default_base_url(&self) -> &str {
        &self.chat_url
    }

    fn complete<'a>(
        &'a self,
        request: &'a LlmRequest,
        api_key: &'a str,
        model: &'a str,
    ) -> ProviderResponseFuture<'a> {
        Box::pin(async move {
            // ChatGPT-subscription OAuth tokens are rejected by api.openai.com;
            // route them to the Codex backend (Responses API) instead.
            if super::codex::is_chatgpt_oauth_token(api_key) {
                return super::codex::complete(request, api_key, model).await;
            }
            let mut body = self.build_body(request, model);
            body["stream"] = serde_json::Value::Bool(false);

            let resp = self
                .post(request, api_key)
                .json(&body)
                .send()
                .await
                .map_err(http_error)?;

            let status = resp.status();
            let json: Value = resp.json().await.map_err(json_parse_error)?;

            if !status.is_success() {
                let err_msg = json["error"]["message"].as_str().unwrap_or("Unknown error");
                return Err(whycodes_core::Error::llm(format!(
                    "OpenAI API error ({}): {}",
                    status, err_msg
                )));
            }

            let choice = &json["choices"][0];
            let message = &choice["message"];
            let content = crate::openai_compat::content_blocks_from_chat_message(message);

            let usage = &json["usage"];
            Ok(LlmResponse {
                content,
                stop_reason: choice["finish_reason"].as_str().map(str::to_string),
                usage: crate::openai_compat::usage_from_chat_completion(usage),
                model: model.to_string(),
            })
        })
    }

    fn stream<'a>(
        &'a self,
        request: &'a LlmRequest,
        api_key: &'a str,
        model: &'a str,
    ) -> ProviderStreamFuture<'a> {
        Box::pin(async move {
            // See `complete`: JWT-shaped subscription tokens go to the Codex
            // backend, API keys keep the chat-completions path.
            if super::codex::is_chatgpt_oauth_token(api_key) {
                return super::codex::stream(request, api_key, model).await;
            }
            let mut body = self.build_body(request, model);
            crate::openai_compat::attach_stream_usage_option(&mut body);

            let resp = self
                .post(request, api_key)
                .json(&body)
                .send()
                .await
                .map_err(http_error)?;

            if !resp.status().is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(whycodes_core::Error::llm(format!(
                    "OpenAI API error: {}",
                    text
                )));
            }

            Ok(crate::openai_compat::chat_sse_stream(resp, "openai"))
        })
    }
}

fn http_error(err: impl std::fmt::Display) -> whycodes_core::Error {
    whycodes_core::Error::llm(format!("HTTP error: {err}"))
}

fn json_parse_error(err: impl std::fmt::Display) -> whycodes_core::Error {
    whycodes_core::Error::llm(format!("JSON parse error: {err}"))
}

#[cfg(test)]
pub(crate) fn http_error_for_tests(err: &str) -> whycodes_core::Error {
    http_error(err)
}

#[cfg(test)]
pub(crate) fn json_parse_error_for_tests(err: &str) -> whycodes_core::Error {
    json_parse_error(err)
}

impl Default for OpenAiProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "openai_tests.rs"]
mod tests;
