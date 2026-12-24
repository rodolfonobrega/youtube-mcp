//! Cliente LLM compatível com OpenAI para o gateway Experiential.
use anyhow::{Context, Result};
use reqwest::Client as HttpClient;
use serde::{Deserialize, Serialize};
use std::env;

/// Modelo suportado: deepseek-v4.1-flash-1214-uncensored:free
pub const DEEPSEEK_V4_FLASH: &str = "deepseek-v4.1-flash-1214-uncensored:free";
pub const EXPERIENTIAL_BASE_URL: &str = "https://api.experientiallabs.ai/v1";

/// Variável de ambiente para a chave da API Experiential.
pub const EXPLABS_API_KEY_ENV: &str = "EXPLABS_API_KEY";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    #[serde(rename = "type")]
    pub tool_type: String,
    pub function: Function,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Function {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolChoice {
    None,
    Auto,
    Required,
    Function { function: FunctionName },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionName {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub object: String,
    pub created: u64,
    pub model: String,
    pub choices: Vec<Choice>,
    pub usage: Usage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choice {
    pub index: u32,
    pub message: ChatMessage,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
}

#[derive(Clone)]
pub struct ExperientialClient {
    http: HttpClient,
    base_url: String,
    api_key: String,
    default_model: String,
}

impl std::fmt::Debug for ExperientialClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExperientialClient")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("default_model", &self.default_model)
            .finish()
    }
}

impl ExperientialClient {
    /// Cria um novo cliente usando a variável de ambiente EXPLABS_API_KEY.
    pub fn new() -> Result<Self> {
        let api_key = env::var(EXPLABS_API_KEY_ENV).context(format!(
            "Variável de ambiente {} não definida",
            EXPLABS_API_KEY_ENV
        ))?;
        Self::with_key(api_key)
    }

    /// Cria um cliente com uma chave específica (útil para testes).
    pub fn with_key(api_key: impl Into<String>) -> Result<Self> {
        let http = HttpClient::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?;
        Ok(Self {
            http,
            base_url: EXPERIENTIAL_BASE_URL.to_string(),
            api_key: api_key.into(),
            default_model: DEEPSEEK_V4_FLASH.to_string(),
        })
    }

    /// Cria um cliente com URL base personalizada.
    pub fn with_base_url(api_key: impl Into<String>, base_url: impl Into<String>) -> Result<Self> {
        let http = HttpClient::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?;
        Ok(Self {
            http,
            base_url: base_url.into(),
            api_key: api_key.into(),
            default_model: DEEPSEEK_V4_FLASH.to_string(),
        })
    }

    /// Define o modelo padrão.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = model.into();
        self
    }

    /// Envia uma requisição de chat completion.
    pub async fn chat(&self, request: ChatCompletionRequest) -> Result<ChatCompletionResponse> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .header("Content-Type", "application/json")
            .json(&request)
            .send()
            .await
            .context("Falha ao enviar requisição para Experiential")?;

        let status = response.status();
        if !status.is_success() {
            let error_text = response.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!(
                "Experiential API error ({}): {}",
                status,
                error_text
            ));
        }

        let result = response
            .json::<ChatCompletionResponse>()
            .await
            .context("Resposta inválida do Experiential")?;
        Ok(result)
    }

    /// Helper para chat simples com uma mensagem de usuário.
    pub async fn chat_simple(&self, user_message: &str) -> Result<ChatCompletionResponse> {
        let request = ChatCompletionRequest {
            model: self.default_model.clone(),
            messages: vec![ChatMessage {
                role: "user".to_string(),
                content: user_message.to_string(),
            }],
            temperature: None,
            max_tokens: None,
            stream: Some(false),
            tools: None,
            tool_choice: None,
        };
        self.chat(request).await
    }

    /// Helper para chat com system prompt e user message.
    pub async fn chat_with_system(
        &self,
        system_prompt: &str,
        user_message: &str,
    ) -> Result<ChatCompletionResponse> {
        let request = ChatCompletionRequest {
            model: self.default_model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".to_string(),
                    content: system_prompt.to_string(),
                },
                ChatMessage {
                    role: "user".to_string(),
                    content: user_message.to_string(),
                },
            ],
            temperature: None,
            max_tokens: None,
            stream: Some(false),
            tools: None,
            tool_choice: None,
        };
        self.chat(request).await
    }

    /// Retorna o modelo padrão configurado.
    pub fn model(&self) -> &str {
        &self.default_model
    }

    /// Retorna a URL base configurada.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_client_creation_without_env_fails() {
        // Remove a variável se existir
        unsafe { env::remove_var(EXPLABS_API_KEY_ENV) };
        let result = ExperientialClient::new();
        assert!(result.is_err());
    }

    #[test]
    fn test_client_creation_with_key() {
        let client = ExperientialClient::with_key("test-key").unwrap();
        assert_eq!(client.model(), DEEPSEEK_V4_FLASH);
        assert_eq!(client.base_url(), EXPERIENTIAL_BASE_URL);
    }

    #[test]
    fn test_chat_request_serialization() {
        let request = ChatCompletionRequest {
            model: DEEPSEEK_V4_FLASH.to_string(),
            messages: vec![ChatMessage {
                role: "user".to_string(),
                content: "Hello".to_string(),
            }],
            temperature: Some(0.7),
            max_tokens: Some(100),
            stream: Some(false),
            tools: None,
            tool_choice: None,
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["model"], DEEPSEEK_V4_FLASH);
        assert_eq!(json["messages"][0]["role"], "user");
        let temp = json["temperature"].as_f64().unwrap();
        assert!((temp - 0.7).abs() < 0.001, "temperature={}", temp);
    }
}
