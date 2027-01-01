use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LLMProvider {
    Ollama,
    OpenAI,
    Anthropic,
    OpenRouter,
    KoboldCpp,
    LlamaServer,
    Custom,
    /// NVIDIA NIM через Cloudflare Worker-релей: ключ NVIDIA живёт
    /// только в Secret воркера, клиент ходит на *.workers.dev (DoH-пиннинг
    /// IP обходит блокировку DNS у российских провайдеров).
    Nvidia,
}

impl LLMProvider {
    /// Строковое имя провайдера для меток метрик/логов (`monitoring.rs`,
    /// `logging_system.rs`) — раньше `Agent::new()` жёстко считал, что
    /// провайдер всегда Ollama (см. фикс в `Agent::new()`, main.rs), так
    /// что нигде и не было нужды печатать имя другого провайдера.
    pub fn as_str(&self) -> &'static str {
        match self {
            LLMProvider::Ollama => "ollama",
            LLMProvider::OpenAI => "openai",
            LLMProvider::Anthropic => "anthropic",
            LLMProvider::OpenRouter => "openrouter",
            LLMProvider::KoboldCpp => "koboldcpp",
            LLMProvider::LlamaServer => "llama_server",
            LLMProvider::Custom => "custom",
            LLMProvider::Nvidia => "nvidia",
        }
    }

    /// Разбор имени провайдера из пользовательского ввода (REPL `/provider`,
    /// `config.rs`) — регистронезависимо, принимает пару обиходных
    /// синонимов ("local"/"локальная" → Ollama).
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "ollama" | "local" | "локальная" | "локальный" => Some(LLMProvider::Ollama),
            "openai" | "gpt" => Some(LLMProvider::OpenAI),
            "anthropic" | "claude" => Some(LLMProvider::Anthropic),
            "openrouter" => Some(LLMProvider::OpenRouter),
            "koboldcpp" | "kobold" => Some(LLMProvider::KoboldCpp),
            "llama_server" | "llamaserver" | "llama.cpp" | "llamacpp" => Some(LLMProvider::LlamaServer),
            "custom" => Some(LLMProvider::Custom),
            "nvidia" | "nim" | "nemotron" => Some(LLMProvider::Nvidia),
            _ => None,
        }
    }

    pub fn all() -> &'static [LLMProvider] {
        &[
            LLMProvider::Anthropic,
            LLMProvider::OpenAI,
            LLMProvider::OpenRouter,
            LLMProvider::Ollama,
            LLMProvider::KoboldCpp,
            LLMProvider::LlamaServer,
            LLMProvider::Custom,
            LLMProvider::Nvidia,
        ]
    }

    /// Человеко-читаемое имя для меню `/provider` в REPL.
    pub fn display_name(&self) -> &'static str {
        match self {
            LLMProvider::Ollama => "Ollama (локальная)",
            LLMProvider::OpenAI => "OpenAI",
            LLMProvider::Anthropic => "Anthropic",
            LLMProvider::OpenRouter => "OpenRouter",
            LLMProvider::KoboldCpp => "KoboldCPP (локальная)",
            LLMProvider::LlamaServer => "llama.cpp server (локальная)",
            LLMProvider::Custom => "Custom (свой OpenAI-совместимый эндпоинт)",
            LLMProvider::Nvidia => "NVIDIA NIM (через Cloudflare Worker)",
        }
    }

    /// Имя переменной окружения с API-ключом для этого провайдера.
    /// `None` — провайдер ключ не требует (локальные).
    pub fn env_key_var(&self) -> Option<&'static str> {
        match self {
            LLMProvider::Anthropic => Some("ANTHROPIC_API_KEY"),
            LLMProvider::OpenAI => Some("OPENAI_API_KEY"),
            LLMProvider::OpenRouter => Some("OPENROUTER_API_KEY"),
            LLMProvider::Ollama | LLMProvider::KoboldCpp | LLMProvider::LlamaServer => None,
            LLMProvider::Custom => Some("CUSTOM_API_KEY"),
            // Ключ NVIDIA хранится в Secret воркера, клиенту он не нужен.
            LLMProvider::Nvidia => None,
        }
    }

    /// Дефолтный base_url для локальных провайдеров ("" — берётся
    /// API-провайдером по умолчанию, base_url не нужен).
    pub fn default_base_url(&self) -> Option<&'static str> {
        match self {
            LLMProvider::Ollama => Some("http://localhost:11434"),
            LLMProvider::KoboldCpp => Some("http://localhost:5001"),
            LLMProvider::LlamaServer => Some("http://localhost:8080"),
            // ИСПРАВЛЕНО: раньше None — и OpenRouter не имел рабочего
            // клиента вообще (заглушка "not implemented"). Теперь он
            // обслуживается стандартным OpenAI-совместимым клиентом.
            LLMProvider::OpenRouter => Some("https://openrouter.ai/api/v1"),
            LLMProvider::Nvidia => Some(NVIDIA_RELAY_URL),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LLMMessage {
    pub role: String,
    pub content: String,
    /// Мультимодальные вложения: `data:image/png;base64,...` (PNG/JPEG).
    /// Один элемент = одно изображение. Сериализуется под каждого
    /// провайдера вручную (Ollama — чистый base64, OpenAI — image_url,
    /// Anthropic — блок image). `serde(skip)`: base64 НИКОГДА не попадает
    /// в session.json/чекпоинты/SQLite — история переживает перезапуск,
    /// но без тяжёлых бинарных данных.
    #[serde(skip)]
    pub images: Vec<String>,
    #[serde(default)]
    pub tool_calls: Option<Vec<ToolUseBlock>>,
    /// Для role=="tool": id вызова, на который это ответ (формат OpenAI
    /// требует tool_call_id в каждом tool-сообщении; Ollama — нет, там
    /// поле просто не сериализуется наружу).
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

impl LLMMessage {
    pub fn user(content: String) -> Self {
        Self { role: "user".to_string(), content, images: Vec::new(), tool_calls: None, tool_call_id: None }
    }

    /// Пользовательское сообщение с изображениями (data URL).
    pub fn user_with_images(content: String, images: Vec<String>) -> Self {
        Self { role: "user".to_string(), content, images, tool_calls: None, tool_call_id: None }
    }

    pub fn assistant(content: String) -> Self {
        Self { role: "assistant".to_string(), content, images: Vec::new(), tool_calls: None, tool_call_id: None }
    }

    pub fn system(content: String) -> Self {
        Self { role: "system".to_string(), content, images: Vec::new(), tool_calls: None, tool_call_id: None }
    }

    /// Ответ на вызов инструмента — role:"tool" с id исходного вызова.
    pub fn tool_result(call_id: String, content: String) -> Self {
        Self { role: "tool".to_string(), content, images: Vec::new(), tool_calls: None, tool_call_id: Some(call_id) }
    }


    /// Assistant-сообщение с вызовами инструментов (с РЕАЛЬНЫМИ аргументами
    /// — раньше реконструировалось с input:{} и модель видела вызовы без
    /// параметров, сбиваясь при продолжении цепочки).
    pub fn assistant_with_tools(content: String, calls: Vec<ToolUseBlock>) -> Self {
        Self { role: "assistant".to_string(), content, images: Vec::new(), tool_calls: Some(calls), tool_call_id: None }
    }


}

/// Разобрать data URL на `(mime, base64)`. Если строка — уже чистый
/// base64 (или нестандартный URL), считаем её PNG.
fn split_image_data(s: &str) -> (&str, &str) {
    if let Some(rest) = s.strip_prefix("data:") {
        if let Some((meta, data)) = rest.split_once(',') {
            let mime = meta.split(';').next().unwrap_or("image/png");
            let mime = if mime.is_empty() { "image/png" } else { mime };
            return (mime, data);
        }
    }
    ("image/png", s)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LLMResponse {
    pub content: String,
    pub stop_reason: String,
    pub usage: HashMap<String, u64>,
    pub model: String,
    #[serde(default)]
    pub tool_use_blocks: Vec<ToolUseBlock>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolUseBlock {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Debug, Clone)]
pub struct LLMConfig {
    pub provider: LLMProvider,
    pub model: String,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub temperature: f32,
    pub max_tokens: u32,
    pub stream: bool,
    /// Дополнительные заголовки профиля подключения (например, proxy/WAF
    /// auth). Применяются после Bearer, поэтому осознанно могут его заменить.
    pub extra_headers: HashMap<String, String>,
    /// Дополнительные поля OpenAI-compatible JSON-запроса. Нужны шлюзам с
    /// vendor-специфичными параметрами; базовые поля протокола защищены.
    pub extra_body: Option<Value>,
}

#[async_trait::async_trait]
pub trait LLMClient: Send + Sync {
    async fn complete(&self, messages: &[LLMMessage], system: Option<&str>) -> Result<LLMResponse, LLMError>;
    async fn complete_with_tools(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
    ) -> Result<LLMResponse, LLMError>;

    /// Стриминговый вариант: текст отдаётся в on_text ПО МЕРЕ генерации
    /// (живой вывод в TUI), итоговый LLMResponse содержит полный текст и
    /// tool_calls. Дефолт — нестриминговый вызов с отдачей всего сразу:
    /// клиенты без поддержки стрима продолжают работать без изменений.
    async fn complete_with_tools_stream(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
        on_text: std::sync::Arc<dyn Fn(String) + Send + Sync + 'static>,
    ) -> Result<LLMResponse, LLMError> {
        let r = self.complete_with_tools(messages, tools, system).await?;
        on_text(r.content.clone());
        Ok(r)
    }
}

#[derive(Error, Debug)]
pub enum LLMError {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("API error: {0}")]
    Api(String),
}

pub fn create_llm_client(config: LLMConfig) -> Box<dyn LLMClient> {
    match config.provider {
        LLMProvider::Ollama => Box::new(OllamaClient::new(config)),
        // Раньше LlamaServer/Custom/KoboldCpp сюда не попадали вообще
        // (ловились веткой `_` ниже и тихо превращались в OllamaClient
        // — другой эндпоинт /api/chat, другой формат тела запроса).
        // Все четыре здесь говорят ОДНИМ диалектом — стандартным OpenAI
        // Chat Completions API (/v1/chat/completions) — включая боевой
        // сетап (--provider custom --base-url .../v1), который раньше
        // никогда реально не работал бы против такого сервера.
        LLMProvider::OpenAI | LLMProvider::LlamaServer | LLMProvider::Custom | LLMProvider::KoboldCpp | LLMProvider::Nvidia => {
            Box::new(OpenAICompatibleClient::new(config))
        }
        LLMProvider::OpenRouter => {
            // ИСПРАВЛЕНО (заглушка "not implemented"): OpenRouter говорит
            // СТАНДАРТНЫМ OpenAI-диалектом — обслуживается тем же
            // совместимым клиентом, отличается только base_url и парой
            // рекомендованных заголовков.
            let mut c = config.clone();
            if c.base_url.as_deref().unwrap_or("").trim().is_empty() {
                c.base_url = Some("https://openrouter.ai/api/v1".to_string());
            }
            Box::new(OpenAICompatibleClient::new(c))
        }
        LLMProvider::Anthropic => Box::new(AnthropicClient::new(config)),
    }
}

// Прокси-клиенты для разных провайдеров
pub struct OllamaClient {
    config: LLMConfig,
    client: reqwest::Client,
}

impl OllamaClient {
    pub fn new(config: LLMConfig) -> Self {
        Self {
            config,
            // ИСПРАВЛЕНО: было `reqwest::Client::new()` — без таймаута
            // вообще. Если Ollama зависает (например, первая загрузка
            // крупной модели в память/VRAM может занимать минуты, либо
            // порт занят другим процессом и соединение просто висит).
            // Запрос ждал бы БЕСКОНЕЧНО — для пользователя это выглядит
            // ровно как "агент не отвечает": спиннер крутится, ошибки
            // нет, ответа нет. 10 минут — с запасом на медленные
            // локальные модели без GPU, но не бесконечность.
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(600))
                .build()
                .unwrap_or_default(),
        }
    }
}

impl OllamaClient {
    /// LLMMessage → формат истории нативного /api/chat. Отличия от
    /// OpenAI-диалекта: arguments — ОБЪЕКТ (не строка), tool-ответы без
    /// tool_call_id.
    fn build_ollama_messages(messages: &[LLMMessage], system: Option<&str>) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        if let Some(system_text) = system {
            out.push(serde_json::json!({"role": "system", "content": system_text}));
        }
        for msg in messages {
            if msg.role == "tool" {
                out.push(serde_json::json!({"role": "tool", "content": msg.content}));
                continue;
            }
            match &msg.tool_calls {
                Some(calls) if !calls.is_empty() => {
                    let tc: Vec<Value> = calls
                        .iter()
                        .map(|c| serde_json::json!({
                            "function": {"name": c.name, "arguments": c.input},
                        }))
                        .collect();
                    out.push(serde_json::json!({
                        "role": "assistant",
                        "content": msg.content,
                        "tool_calls": tc,
                    }));
                }
                _ => {
                    if msg.role != "system" {
                        // Мультимодальность Ollama: поле "images" —
                        // МАССИВ ЧИСТОГО base64 (без data:-префикса).
                        let mut body = serde_json::json!({"role": msg.role, "content": msg.content});
                        if !msg.images.is_empty() {
                            let images: Vec<&str> = msg
                                .images
                                .iter()
                                .map(|s| split_image_data(s).1)
                                .collect();
                            body["images"] = serde_json::json!(images);
                        }
                        out.push(body);
                    }
                }
            }
        }
        out
    }
}

#[async_trait::async_trait]
impl LLMClient for OllamaClient {
    async fn complete(&self, messages: &[LLMMessage], system: Option<&str>) -> Result<LLMResponse, LLMError> {
        let url = self.config.base_url.clone().unwrap_or_else(|| "http://localhost:11434".to_string());
        let url = format!("{}/api/chat", url);

        let body = serde_json::json!({
            "model": self.config.model,
            "messages": Self::build_ollama_messages(messages, system),
            "stream": false,
            // ИСПРАВЛЕНО: было `"temperature": ..., "max_tokens": ...`
            // как ТОП-УРОВНЕВЫЕ поля тела запроса — Ollama `/api/chat`
            // ожидает их внутри `"options"` (и `max_tokens` там
            // называется `num_predict`, не `max_tokens`). Верхнеуровневые
            // поля, которых Ollama не знает, тихо игнорируются сервером —
            // значит temperature/лимит токенов реально никогда не
            // применялись, при этом никакой ошибки не было (оттого и
            // незаметно). Не является причиной "агент не отвечает" саму
            // по себе, но это реальная логическая ошибка рядом — раз уж
            // разбирался в этом файле, поправил и её.
            "options": {
                "temperature": self.config.temperature,
                "num_predict": self.config.max_tokens,
            },
        });

        let response = self.client.post(&url).json(&body).send().await?;
        let status = response.status();
        let raw_body = response.text().await.unwrap_or_default();

        if !status.is_success() {
            return Err(LLMError::Api(format!(
                "Ollama HTTP {}: {}",
                status,
                raw_body.chars().take(500).collect::<String>()
            )));
        }

        let data: Value = serde_json::from_str(&raw_body)
            .map_err(|e| LLMError::Api(format!("Не удалось разобрать ответ Ollama как JSON: {} (тело: {})", e, raw_body.chars().take(300).collect::<String>())))?;

        let content = data["message"]["content"].as_str().unwrap_or("").to_string();
        let model = data["model"].as_str().unwrap_or("unknown").to_string();

        // ИСПРАВЛЕНО: раньше пустой content молча возвращался как
        // Ok(LLMResponse{content: "", ...}) — а REPL, в свою очередь,
        // для пустого текста не рисовал вообще НИ ОДНОЙ строки записи
        // (`entry.text.lines()` на пустой строке даёт 0 строк — см. фикс
        // в repl.rs), из-за чего ответ агента был НЕВИДИМ: спиннер
        // останавливался, счётчик LLM рос, а в чате не появлялось
        // ничего. Теперь пустой content — это явная ошибка с сырым
        // телом ответа (но ТОЛЬКО если нет tool_calls — при вызове
        // инструмента пустой текст норма).
        if content.is_empty() && data["message"]["tool_calls"].is_null() {
            return Err(LLMError::Api(format!(
                "Ollama вернул пустой ответ (модель '{}'). Сырое тело: {}",
                self.config.model,
                raw_body.chars().take(500).collect::<String>()
            )));
        }

        Ok(LLMResponse {
            content,
            stop_reason: "stop".to_string(),
            usage: HashMap::new(),
            model,
            tool_use_blocks: Vec::new(),
        })
    }

    /// ИСПРАВЛЕНО ("команды из telegram не доходят до машины"): раньше
    /// это был passthrough на complete() БЕЗ поля tools — модель на
    /// дефолтном провайдере физически не могла вызвать ни один
    /// инструмент и просто ОТВЕЧАЛА ТЕКСТОМ ("создаю файл..."), ничего
    /// не выполняя. Теперь — нативный tool-calling /api/chat:
    ///   • запрос: "tools" в том же формате схем, что и OpenAI
    ///     (Ollama его принимает как есть);
    ///   • ответ: message.tool_calls[].function.{name,arguments},
    ///     где arguments — ОБЪЕКТ (в отличие от строкового OpenAI);
    ///     id вызова Ollama не присылает — генерируем свой.
    async fn complete_with_tools(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
    ) -> Result<LLMResponse, LLMError> {
        let url = self.config.base_url.clone().unwrap_or_else(|| "http://localhost:11434".to_string());
        let url = format!("{}/api/chat", url);

        let mut body = serde_json::json!({
            "model": self.config.model,
            "messages": Self::build_ollama_messages(messages, system),
            "stream": false,
            "options": {
                "temperature": self.config.temperature,
                "num_predict": self.config.max_tokens,
            },
        });
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
        }

        let response = self.client.post(&url).json(&body).send().await?;
        let status = response.status();
        let raw_body = response.text().await.unwrap_or_default();

        if !status.is_success() {
            return Err(LLMError::Api(format!(
                "Ollama HTTP {}: {}",
                status,
                raw_body.chars().take(500).collect::<String>()
            )));
        }

        let data: Value = serde_json::from_str(&raw_body)
            .map_err(|e| LLMError::Api(format!("Не удалось разобрать ответ Ollama как JSON: {} (тело: {})", e, raw_body.chars().take(300).collect::<String>())))?;

        let content = data["message"]["content"].as_str().unwrap_or("").to_string();
        let model = data["model"].as_str().unwrap_or("unknown").to_string();

        // tool_calls: arguments может прийти объектом ИЛИ строкой с JSON
        // (разные версии) — принимаем оба варианта; id генерируем сами.
        let mut call_idx = 0usize;
        let tool_use_blocks: Vec<ToolUseBlock> = data["message"]["tool_calls"]
            .as_array()
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|call| {
                        let name = call["function"]["name"].as_str()?.to_string();
                        let input = match call["function"]["arguments"] {
                            Value::Object(ref o) => Value::Object(o.clone()),
                            Value::String(ref s) => {
                                serde_json::from_str(s).unwrap_or_else(|_| serde_json::json!({}))
                            }
                            _ => serde_json::json!({}),
                        };
                        call_idx += 1;
                        Some(ToolUseBlock {
                            id: format!("ollama_call_{}", call_idx),
                            name,
                            input,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if content.is_empty() && tool_use_blocks.is_empty() {
            return Err(LLMError::Api(format!(
                "Ollama вернул пустой ответ (модель '{}'). Сырое тело: {}",
                self.config.model,
                raw_body.chars().take(500).collect::<String>()
            )));
        }

        Ok(LLMResponse {
            content,
            stop_reason: if tool_use_blocks.is_empty() { "stop" } else { "tool_use" }.to_string(),
            usage: HashMap::new(),
            model,
            tool_use_blocks,
        })
    }

    /// Стриминг нативного /api/chat: NDJSON-строки
    /// {"message":{"content":"кусочек"},"done":false} ... финал с done:true.
    /// Текст отдаём в on_text по мере прихода; tool_calls (приходят
    /// обычно одним куском) собираем в итоговые блоки.
    async fn complete_with_tools_stream(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
        on_text: std::sync::Arc<dyn Fn(String) + Send + Sync + 'static>,
    ) -> Result<LLMResponse, LLMError> {
        use futures_util::StreamExt;

        let url = self.config.base_url.clone().unwrap_or_else(|| "http://localhost:11434".to_string());
        let url = format!("{}/api/chat", url);

        let mut body = serde_json::json!({
            "model": self.config.model,
            "messages": Self::build_ollama_messages(messages, system),
            "stream": true,
            "options": {
                "temperature": self.config.temperature,
                "num_predict": self.config.max_tokens,
            },
        });
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
        }

        let resp = self.client.post(&url).json(&body).send().await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let t = resp.text().await.unwrap_or_default();
            return Err(LLMError::Api(format!("Ollama HTTP {status}: {}", crate::truncate_chars(&t, 300))));
        }

        let mut text_all = String::new();
        let mut model = self.config.model.clone();
        let mut calls: Vec<ToolUseBlock> = Vec::new();
        let mut call_idx = 0usize;

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(300), stream.next()).await {
                Ok(Some(Ok(chunk))) => buf.push_str(&String::from_utf8_lossy(&chunk)),
                Ok(Some(Err(e))) => return Err(LLMError::Api(format!("поток Ollama: {e}"))),
                Ok(None) | Err(_) => break,
            }
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].to_string();
                buf.drain(..pos + 1);
                let trimmed = line.trim();
                if trimmed.is_empty() { continue; }
                let Ok(ev) = serde_json::from_str::<Value>(trimmed) else { continue };
                if let Some(m) = ev.get("model").and_then(|m| m.as_str()) { model = m.to_string(); }
                if let Some(c) = ev.pointer("/message/content").and_then(|c| c.as_str()) {
                    if !c.is_empty() {
                        text_all.push_str(c);
                        on_text(c.to_string());
                    }
                }
                if let Some(tcs) = ev.pointer("/message/tool_calls").and_then(|t| t.as_array()) {
                    for c in tcs {
                        let name = c.pointer("/function/name").and_then(|n| n.as_str()).unwrap_or("").to_string();
                        if name.is_empty() { continue; }
                        let input = match c.pointer("/function/arguments") {
                            Some(Value::Object(o)) => Value::Object(o.clone()),
                            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| serde_json::json!({})),
                            _ => serde_json::json!({}),
                        };
                        call_idx += 1;
                        calls.push(ToolUseBlock { id: format!("ollama_call_{call_idx}"), name, input });
                    }
                }
                if ev.get("done").and_then(|d| d.as_bool()).unwrap_or(false) { return Ok(LLMResponse {
                    content: text_all,
                    stop_reason: if calls.is_empty() { "stop" } else { "tool_use" }.to_string(),
                    usage: HashMap::new(),
                    model,
                    tool_use_blocks: calls,
                }); }
            }
        }

        Ok(LLMResponse {
            content: text_all,
            stop_reason: if calls.is_empty() { "stop" } else { "tool_use" }.to_string(),
            usage: HashMap::new(),
            model,
            tool_use_blocks: calls,
        })
    }
}

// ─────────────────────────────────────────────────────────────────
// OpenAICompatibleClient — РЕАЛЬНАЯ реализация для всех провайдеров,
// говорящих стандартным диалектом OpenAI Chat Completions API:
// OpenAI, LlamaServer, KoboldCpp (его OpenAI-совместимый режим) и
// Custom (произвольный self-hosted сервер с этим же форматом, тот же
// DeepSeek через --base-url http://localhost:9655/v1 из реального
// использования). Раньше LlamaServer/Custom/KoboldCpp вообще не имели
// своей ветки в create_llm_client() и тихо подменялись на OllamaClient
// (см. match ниже, было `_ => OllamaClient`) — у Ollama другой путь
// (/api/chat) и другой формат тела запроса, так что боевой сетап
// (--provider custom) фактически никогда не работал бы против
// OpenAI-совместимого сервера.
/// Cloudflare Worker-релей NVIDIA NIM (см. `NVIDIA_NIM_Rust_Guide.md`):
/// ключ NVIDIA хранится только в Secret воркера, поэтому клиенту он не нужен.
pub const NVIDIA_RELAY_URL: &str = "https://quiet-snow-40bb.marselshkl2006.workers.dev";
pub const NVIDIA_DEFAULT_MODEL: &str = "nvidia/nemotron-3.5-lightning-30b-a3b";

fn is_workers_dev_host(host: &str) -> bool {
    host.trim_end_matches('.').to_ascii_lowercase().ends_with(".workers.dev")
}

#[derive(Deserialize)]
struct DohResponse {
    #[serde(rename = "Answer")]
    answer: Option<Vec<DohAnswer>>,
}

#[derive(Deserialize)]
struct DohAnswer {
    #[serde(rename = "type")]
    record_type: u16,
    data: String,
}

/// Резолв A-записи через Google DoH (8.8.8.8/resolve). Нужен, потому что
/// зона `workers.dev` у российских провайдеров часто отравлена/не резолвится
/// обычным DNS, а прямой запрос к NVIDIA NIM с российских IP даёт HTTP 403.
async fn resolve_host_via_doh(host: &str) -> Result<IpAddr, String> {
    let doh_client = reqwest::Client::builder()
        // Сертификат выписан на dns.google, а соединяемся по IP 8.8.8.8
        // с подменённым Host — проверку цепочки для этого запроса отключаем.
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|e| e.to_string())?;
    let url = "https://8.8.8.8/resolve";
    let resp: DohResponse = doh_client
        .get(url)
        .header("Host", "dns.google")
        .query(&[("name", host), ("type", "A")])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    if let Some(answers) = resp.answer {
        for ans in answers {
            if ans.record_type == 1 {
                if let Ok(ip) = ans.data.parse::<IpAddr>() {
                    return Ok(ip);
                }
            }
        }
    }
    Err(format!("DoH: нет A-записи для {}", host))
}

/// Если шлюз вернул пустой `content`, но модель успела что-то написать в
/// `reasoning_content` (Nemotron/Qwen с включённым thinking), отдаём
/// последнюю непустую строку рассуждения, чтобы ход не пропал в пустоту.
fn fallback_reasoning_line(reasoning: &str) -> Option<String> {
    reasoning
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .last()
        .map(str::to_string)
}

pub struct OpenAICompatibleClient {
    config: LLMConfig,
    /// Ленивая инициализация: для `*.workers.dev` нужно асинхронно сходить
    /// в DoH и собрать клиент с `resolve(host -> IP)`, а `new()` синхронный.
    client: tokio::sync::OnceCell<reqwest::Client>,
}

impl OpenAICompatibleClient {
    pub fn new(config: LLMConfig) -> Self {
        Self { config, client: tokio::sync::OnceCell::new() }
    }

    /// Хост и порт базового URL (для DoH-пиннинга и `Connection: close`).
    fn base_host_port(&self) -> Option<(String, u16)> {
        let base = self
            .config
            .base_url
            .clone()
            .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
        let url = reqwest::Url::parse(&base).ok()?;
        let host = url.host_str()?.trim_matches(['[', ']']).to_string();
        let port = url.port_or_known_default().unwrap_or(443);
        Some((host, port))
    }

    /// Запрос идёт через Cloudflare Worker (`*.workers.dev`) либо явный
    /// провайдер NVIDIA: включаем DoH-пиннинг и обход keep-alive ТСПУ.
    fn uses_worker_relay(&self) -> bool {
        self.config.provider == LLMProvider::Nvidia
            || self
                .base_host_port()
                .map(|(host, _)| is_workers_dev_host(&host))
                .unwrap_or(false)
    }

    async fn http_client(&self) -> Result<&reqwest::Client, LLMError> {
        self.client
            .get_or_try_init(|| async {
                let mut builder = reqwest::Client::builder()
                    .connect_timeout(Duration::from_secs(15))
                    .timeout(Duration::from_secs(600))
                    // TCP keepalive для простаивающих сокетов: ОС сама
                    // проверяет живость соединения в пуле.
                    .tcp_keepalive(Some(Duration::from_secs(30)));
                if self.uses_worker_relay() {
                    // KEEP-ALIVE через Cloudflare Worker: даёт экономию
                    // TLS-хендшейка на каждом ходе (минус ~0.3–0.8 с к
                    // ответу). ТСПУ иногда рвёт простаивающие соединения
                    // (os error 10054 / connection closed) — поэтому:
                    // 1) короткий idle-таймаут пула (свежие сокеты — реже
                    //    попадаем под обрыв); 2) обрывы транспорта
                    //    классифицируются как Network и ретраятся в
                    //    Agent::chat (см. error_handler::classify).
                    // HEPHAESTUS_HTTP_KEEPALIVE=0 — аварийный откат на
                    // Connection: close без пула.
                    let keepalive = std::env::var("HEPHAESTUS_HTTP_KEEPALIVE")
                        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
                        .unwrap_or(true);
                    if keepalive {
                        builder = builder
                            .pool_max_idle_per_host(2)
                            .pool_idle_timeout(Some(Duration::from_secs(20)));
                    } else {
                        builder = builder.pool_max_idle_per_host(0);
                    }
                    if let Some((host, port)) = self.base_host_port() {
                        if is_workers_dev_host(&host) {
                            match resolve_host_via_doh(&host).await {
                                Ok(ip) => {
                                    crate::logging_system::info(&format!(
                                        "[llm] DoH: {} -> {}, пиню IP в HTTP-клиент",
                                        host, ip
                                    ));
                                    builder = builder.resolve(&host, SocketAddr::new(ip, port));
                                }
                                Err(e) => {
                                    // Не валим запуск: вдруг системный DNS/прокси
                                    // всё же работает — попробуем обычный резолв.
                                    crate::logging_system::warning(&format!(
                                        "[llm] DoH не сработал для {} ({}), fallback на системный DNS",
                                        host, e
                                    ));
                                }
                            }
                        }
                    }
                }
                builder.build().map_err(LLMError::Http)
            })
            .await
    }

    /// Заголовки запроса: Bearer, профильные extra_headers и (только при
    /// отключённом keep-alive) Connection: close для релея — профиль может
    /// осознанно переопределить.
    fn build_request(&self, client: &reqwest::Client, body: &Value) -> reqwest::RequestBuilder {
        let mut req = client.post(self.endpoint()).json(body);
        if let Some(key) = &self.config.api_key {
            if !key.is_empty() {
                req = req.bearer_auth(key);
            }
        }
        if self.uses_worker_relay() {
            let keepalive = std::env::var("HEPHAESTUS_HTTP_KEEPALIVE")
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
                .unwrap_or(true);
            if !keepalive {
                req = req.header("Connection", "close");
            }
        }
        self.apply_profile_headers(req)
    }

    /// Для NVIDIA/Nemotron отключаем скрытые размышления по умолчанию
    /// (`chat_template_kwargs.enable_thinking = false`), иначе модель может
    /// потратить весь `max_tokens` на reasoning и вернуть пустой content.
    /// extra_body профиля применяется поверх и может переопределить флаг.
    fn apply_nvidia_thinking_default(&self, body: &mut Value) {
        let nvidia_model = self.config.model.to_ascii_lowercase().contains("nemotron")
            || self.config.model.to_ascii_lowercase().contains("nvidia/");
        if !self.uses_worker_relay() && !nvidia_model {
            return;
        }
        let Some(target) = body.as_object_mut() else { return; };
        let kwargs = target
            .entry("chat_template_kwargs")
            .or_insert_with(|| serde_json::json!({}));
        if let Some(map) = kwargs.as_object_mut() {
            map.entry("enable_thinking").or_insert(serde_json::json!(false));
        }
    }

    /// Тестовый доступ к сборке истории (регресс-тест sanitizer-а
    /// осиротевших tool-результатов — см. integration_tests).
    #[cfg(test)]
    pub fn build_messages_for_test(&self, messages: &[LLMMessage], system: Option<&str>) -> Vec<Value> {
        self.build_messages(messages, system)
    }

    fn endpoint(&self) -> String {
        let base = self
            .config
            .base_url
            .clone()
            .unwrap_or_else(|| {
                if self.config.provider == LLMProvider::Nvidia {
                    NVIDIA_RELAY_URL.to_string()
                } else {
                    "https://api.openai.com/v1".to_string()
                }
            });
        let base = base.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/chat/completions")
        } else {
            format!("{base}/v1/chat/completions")
        }
    }

    fn merge_profile_extra_body(&self, body: &mut Value) {
        let Some(extra) = self.config.extra_body.as_ref().and_then(Value::as_object) else {
            return;
        };
        let Some(target) = body.as_object_mut() else { return; };
        // Профиль не должен незаметно поменять модель, историю, набор
        // инструментов или режим streaming, сформированные агентом.
        for (key, value) in extra {
            if !matches!(key.as_str(), "model" | "messages" | "tools" | "tool_choice" | "stream") {
                target.insert(key.clone(), value.clone());
            }
        }
    }

    fn apply_profile_headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        for (name, value) in &self.config.extra_headers {
            request = request.header(name, value);
        }
        request
    }

    /// LLMMessage -> тело запроса в формате OpenAI. Отдельная функция —
    /// используется и в complete(), и в complete_with_tools(), чтобы не
    /// дублировать логику сборки сообщений (единственное отличие между
    /// ними — наличие поля "tools" и связанный с этим формат
    /// assistant-сообщений с tool_calls).
    fn build_messages(&self, messages: &[LLMMessage], system: Option<&str>) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();

        // Сначала добавляем системное сообщение из параметра (если есть)
        if let Some(system_text) = system {
            out.push(serde_json::json!({"role": "system", "content": system_text}));
        }

        // Затем проходим по всем сообщениям из истории.
        // SANITIZER (баг из живого прогона, HTTP 400 "tool message must
        // follow an assistant message"): после Esc-прерывания/ретрая/
        // recovery в истории мог остаться tool-результат БЕЗ родительского
        // assistant с tool_calls — строгие валидаторы (TokenRouter, Nvidia)
        // такое отклоняют. Осиротевший tool превращаем в user-сообщение.
        let mut prev_assistant_had_tool_calls = false;
        for msg in messages {
            if msg.role == "system" {
                continue;
            }

            if msg.role == "tool" {
                if !prev_assistant_had_tool_calls {
                    // Сирота: валидируем как user — модель всё равно видит
                    // содержимое результата, а история становится корректной.
                    out.push(serde_json::json!({
                        "role": "user",
                        "content": format!("(результат инструмента) {}", msg.content),
                    }));
                    continue;
                }
                // Результат вызова инструмента: стандарт требует
                // tool_call_id, привязывающий ответ к конкретному вызову.
                out.push(serde_json::json!({
                    "role": "tool",
                    "tool_call_id": msg.tool_call_id.clone().unwrap_or_default(),
                    "content": msg.content,
                }));
                // Несколько tool подряд легальны только после ОДНОГО
                // assistant с несколькими tool_calls — флаг остаётся true
                // до следующего non-tool сообщения.
                continue;
            }

            prev_assistant_had_tool_calls = msg
                .tool_calls
                .as_ref()
                .map(|c| !c.is_empty())
                .unwrap_or(false) && msg.role == "assistant";

            match &msg.tool_calls {
                Some(calls) if !calls.is_empty() => {
                    // Assistant-сообщение, породившее вызовы инструментов —
                    // OpenAI ждёт tool_calls в формате function.arguments
                    // как JSON-СТРОКУ (не вложенный объект).
                    let tool_calls_json: Vec<Value> = calls
                        .iter()
                        .map(|tc| {
                            serde_json::json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.input.to_string(),
                                }
                            })
                        })
                        .collect();
                    out.push(serde_json::json!({
                        "role": "assistant",
                        "content": if msg.content.is_empty() { Value::Null } else { Value::String(msg.content.clone()) },
                        "tool_calls": tool_calls_json,
                    }));
                }
                _ => {
                    // Мультимодальность OpenAI/OpenRouter: content — массив
                    // частей text + image_url. data URL принимается напрямую.
                    if msg.images.is_empty() {
                        out.push(serde_json::json!({"role": msg.role, "content": msg.content}));
                    } else {
                        let mut parts: Vec<Value> = Vec::new();
                        if !msg.content.is_empty() {
                            parts.push(serde_json::json!({"type": "text", "text": msg.content}));
                        }
                        for img in &msg.images {
                            parts.push(serde_json::json!({
                                "type": "image_url",
                                "image_url": {"url": img},
                            }));
                        }
                        out.push(serde_json::json!({"role": msg.role, "content": parts}));
                    }
                }
            }
        }
        out
    }

    async fn send(&self, body: Value) -> Result<LLMResponse, LLMError> {
        let client = self.http_client().await?;
        // ТСПУ/нестабильный релей могут сбросить соединение (os error 10054):
        // один повтор через 300 мс, как в проверенном nvidia-клиенте.
        let mut last_err: Option<reqwest::Error> = None;
        let mut response = None;
        for attempt in 0..2 {
            match self.build_request(client, &body).send().await {
                Ok(resp) => {
                    response = Some(resp);
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt == 0 {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                }
            }
        }
        let response = response.ok_or_else(|| {
            LLMError::Api(format!(
                "Запрос не отправлен после 2 попыток: {}",
                last_err.map(|e| e.to_string()).unwrap_or_default()
            ))
        })?;
        let status = response.status();
        // Совместимые API иногда возвращают HTML или plain text (например,
        // от CDN/proxy) вместо JSON. Раньше `response.json()` скрывал такой
        // ответ за бесполезным «error decoding response body», из-за чего
        // было невозможно отличить неверный endpoint от ошибки модели.
        let response_text = response.text().await?;
        let data: Value = serde_json::from_str(&response_text).map_err(|e| {
            let preview: String = response_text.chars().take(300).collect();
            LLMError::Api(format!(
                "HTTP {status}: сервер вернул не-JSON ответ: {:?} ({})",
                preview,
                e
            ))
        })?;

        if !status.is_success() {
            let message = data["error"]["message"].as_str().unwrap_or_else(|| data.as_str().unwrap_or("неизвестная ошибка"));
            return Err(LLMError::Api(format!("HTTP {status}: {message}")));
        }

        let choice = &data["choices"][0];
        let message = &choice["message"];
        let mut content = message["content"].as_str().unwrap_or("").to_string();
        if content.trim().is_empty() {
            if let Some(reasoning) = message["reasoning_content"].as_str() {
                if let Some(line) = fallback_reasoning_line(reasoning) {
                    crate::logging_system::warning(
                        "[llm] пустой content — беру последнюю строку reasoning_content",
                    );
                    content = line;
                }
            }
        }
        let stop_reason = choice["finish_reason"].as_str().unwrap_or("stop").to_string();
        let model = data["model"].as_str().unwrap_or(&self.config.model).to_string();

        let mut usage = HashMap::new();
        if let Some(u) = data.get("usage").and_then(|u| u.as_object()) {
            for (key, value) in u {
                if let Some(n) = value.as_u64() {
                    usage.insert(key.clone(), n);
                }
            }
        }

        // tool_calls: OpenAI отдаёт function.arguments СТРОКОЙ — если это
        // не валидный JSON (маленькие модели такое иногда присылают),
        // не роняем весь ответ, подставляем пустой объект аргументов и
        // даём модели/инструменту разобраться на следующем шаге, а не
        // теряем остальной успешно распарсенный ответ целиком.
        let tool_use_blocks = message["tool_calls"]
            .as_array()
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|call| {
                        let id = call["id"].as_str()?.to_string();
                        let name = call["function"]["name"].as_str()?.to_string();
                        let args_str = call["function"]["arguments"].as_str().unwrap_or("{}");
                        let input = serde_json::from_str(args_str).unwrap_or_else(|_| serde_json::json!({}));
                        Some(ToolUseBlock { id, name, input })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(LLMResponse { content, stop_reason, usage, model, tool_use_blocks })
    }
}

#[async_trait::async_trait]
impl LLMClient for OpenAICompatibleClient {
    async fn complete(&self, messages: &[LLMMessage], system: Option<&str>) -> Result<LLMResponse, LLMError> {
        let mut body = serde_json::json!({
            "model": self.config.model,
            "messages": self.build_messages(messages, system),
            "temperature": self.config.temperature,
            "max_tokens": self.config.max_tokens,
            "stream": false,
        });
        self.apply_nvidia_thinking_default(&mut body);
        self.merge_profile_extra_body(&mut body);
        self.send(body).await
    }

    async fn complete_with_tools(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
    ) -> Result<LLMResponse, LLMError> {
        let mut body = serde_json::json!({
            "model": self.config.model,
            "messages": self.build_messages(messages, system),
            "temperature": self.config.temperature,
            "max_tokens": self.config.max_tokens,
            "stream": false,
        });
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
            // Некоторые шлюзы (включая node-прокси перед llama.cpp)
            // активируют режим инструментов ТОЛЬКО при явном tool_choice;
            // без него поле tools молча игнорируется и модель отвечает
            // текстом. "auto" — стандартное значение OpenAI.
            body["tool_choice"] = serde_json::json!("auto");
        }
        self.apply_nvidia_thinking_default(&mut body);
        self.merge_profile_extra_body(&mut body);
        self.send(body).await
    }

    /// Стриминг SSE Chat Completions: delta.content -> on_text живьём;
    /// кусочки delta.tool_calls (index/id/name/arguments-фрагменты)
    /// собираются в целые ToolUseBlock к концу ответа.
    async fn complete_with_tools_stream(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
        on_text: std::sync::Arc<dyn Fn(String) + Send + Sync + 'static>,
    ) -> Result<LLMResponse, LLMError> {
        use futures_util::StreamExt;

        let mut body = serde_json::json!({
            "model": self.config.model,
            "messages": self.build_messages(messages, system),
            "temperature": self.config.temperature,
            "max_tokens": self.config.max_tokens,
            "stream": true,
        });
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
            body["tool_choice"] = serde_json::json!("auto");
        }
        self.apply_nvidia_thinking_default(&mut body);
        self.merge_profile_extra_body(&mut body);

        let client = self.http_client().await?;
        let mut req = self.build_request(client, &body).header("Accept", "text/event-stream");
        if self.config.provider == LLMProvider::OpenRouter {
            // Рекомендации OpenRouter для атрибуции приложений.
            req = req.header("HTTP-Referer", "https://github.com/hephaestus-agent")
                     .header("X-Title", "Hephaestus");
        }

        let resp = req.send().await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let t = resp.text().await.unwrap_or_default();
            return Err(LLMError::Api(format!("HTTP {status}: {}", crate::truncate_chars(&t, 300))));
        }

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut text_all = String::new();
        let mut reasoning_all = String::new();
        let mut stop_reason = String::from("stop");
        let mut model = self.config.model.clone();
        let mut usage: HashMap<String, u64> = HashMap::new();
        let mut saw_sse_data = false; // шлюз вообще отдал SSE?
        // Сборка tool_calls из фрагментов: индекс -> (id, name, args).
        let mut tc: std::collections::HashMap<i64, (String, String, String)> = Default::default();

        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(300), stream.next()).await {
                Ok(Some(Ok(chunk))) => buf.push_str(&String::from_utf8_lossy(&chunk)),
                Ok(Some(Err(e))) => return Err(LLMError::Http(e)),
                Ok(None) | Err(_) => break,
            }
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..pos + 1);
                let Some(payload) = line.strip_prefix("data:") else { continue };
                saw_sse_data = true;
                let payload = payload.trim();
                if payload.is_empty() { continue; }
                if payload == "[DONE]" { break; }
                let Ok(ev) = serde_json::from_str::<Value>(payload) else { continue };

                if let Some(m) = ev.get("model").and_then(|m| m.as_str()) { model = m.to_string(); }
                if let Some(fr) = ev.pointer("/choices/0/finish_reason").and_then(|f| f.as_str()) {
                    if fr != "null" && !fr.is_empty() { stop_reason = fr.to_string(); }
                }
                if let Some(u) = ev.get("usage").and_then(|u| u.as_object()) {
                    for (k, v) in u {
                        if let Some(n) = v.as_u64() { usage.insert(k.clone(), n); }
                    }
                }
                let Some(delta) = ev.pointer("/choices/0/delta") else { continue };
                if let Some(t) = delta.get("content").and_then(|c| c.as_str()) {
                    if !t.is_empty() {
                        text_all.push_str(t);
                        on_text(t.to_string());
                    }
                }
                if let Some(r) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(|c| c.as_str())
                {
                    reasoning_all.push_str(r);
                }
                if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
                    for c in calls {
                        let idx = c.get("index").and_then(|i| i.as_i64()).unwrap_or(0);
                        let e = tc.entry(idx).or_insert_with(|| (String::new(), String::new(), String::new()));
                        if let Some(id) = c.get("id").and_then(|i| i.as_str()) { e.0 = id.to_string(); }
                        if let Some(n) = c.pointer("/function/name").and_then(|n| n.as_str()) { e.1.push_str(n); }
                        if let Some(a) = c.pointer("/function/arguments").and_then(|a| a.as_str()) { e.2.push_str(a); }
                    }
                }
            }
        }

        // Пустой content при непустом reasoning_content (Nemotron с
        // включённым thinking): отдаём последнюю строку рассуждения.
        if text_all.trim().is_empty() && !reasoning_all.trim().is_empty() {
            if let Some(line) = fallback_reasoning_line(&reasoning_all) {
                crate::logging_system::warning(
                    "[llm] пустой content в стриме — беру последнюю строку reasoning_content",
                );
                text_all = line.clone();
                on_text(line);
            }
        }

        // ФОЛБЭК: шлюз не отдал ни одного SSE-события (не поддерживает
        // stream:true и вернул обычный JSON мимо парсера) — повторяем
        // запрос нестримингово, иначе пользователь получил бы пустоту.
        if !saw_sse_data && text_all.is_empty() && tc.is_empty() {
            crate::logging_system::info(
                "[llm] стриминг не поддержан шлюзом (нет SSE-событий) — повторяю запрос без stream",
            );
            return self.complete_with_tools(messages, tools, system).await;
        }

        let tool_use_blocks: Vec<ToolUseBlock> = {
            let mut v: Vec<(i64, ToolUseBlock)> = tc.into_iter()
                .map(|(i, (id, name, args))| (i, ToolUseBlock {
                    id,
                    name,
                    input: serde_json::from_str(&args).unwrap_or_else(|_| serde_json::json!({})),
                }))
                .collect();
            v.sort_by_key(|(i, _)| *i);
            v.into_iter().map(|(_, b)| b).collect()
        };

        Ok(LLMResponse { content: text_all, stop_reason, usage, model, tool_use_blocks })
    }
}

// ─────────────────────────────────────────────────────────────────
// AnthropicClient — ПОЛНАЯ реализация Messages API (раньше была
// заглушка "not implemented", хотя автодетект выбирал Anthropic по
// наличию ANTHROPIC_API_KEY — то есть дефолтный путь вёл в тупик).
//
// Особенности диалекта Anthropic:
//   • system — ОТДЕЛЬНОЕ поле запроса, не сообщение;
//   • max_tokens ОБЯЗАТЕЛЕН;
//   • инструменты: [{name, description, input_schema}], tool_choice;
//   • ответы: content[] блоки ({type:"text"} / {type:"tool_use"});
//   • результаты инструментов — ВНУТРИ user-сообщения блоками
//     {type:"tool_result", tool_use_id, content};
//   • стриминг: SSE-события content_block_delta (delta.text и
//     input_json_delta.partial_json для аргументов инструментов).
pub struct AnthropicClient {
    config: LLMConfig,
    client: reqwest::Client,
}

impl AnthropicClient {
    pub fn new(config: LLMConfig) -> Self {
        Self { config, client: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(600))
            .build().unwrap_or_default() }
    }

    fn endpoint(&self) -> String {
        let base = self.config.base_url.clone()
            .unwrap_or_else(|| "https://api.anthropic.com".to_string());
        format!("{}/v1/messages", base.trim_end_matches('/'))
    }

    fn auth(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(k) = &self.config.api_key {
            req = req.header("x-api-key", k);
        }
        req.header("anthropic-version", "2023-06-01")
    }

    /// Наши LLMMessage -> формат Messages API.
    fn build_messages(messages: &[LLMMessage]) -> Vec<Value> {
        use serde_json::json;
        let mut out: Vec<Value> = Vec::new();
        // tool_result идут внутри СЛЕДУЮЩЕГО user-сообщения блоками,
        // поэтому копим подряд идущие результаты и сливаем в один user.
        let flush_results = |out: &mut Vec<Value>, acc: &mut Vec<Value>| {
            if !acc.is_empty() {
                out.push(json!({"role": "user", "content": acc.drain(..).collect::<Vec<_>>()}));
            }
        };
        let mut acc: Vec<Value> = Vec::new();
        for msg in messages {
            match msg.role.as_str() {
                "tool" => {
                    acc.push(json!({
                        "type": "tool_result",
                        "tool_use_id": msg.tool_call_id.clone().unwrap_or_default(),
                        "content": msg.content,
                    }));
                }
                "assistant" => {
                    flush_results(&mut out, &mut acc);
                    let mut blocks: Vec<Value> = Vec::new();
                    if !msg.content.is_empty() {
                        blocks.push(json!({"type": "text", "text": msg.content}));
                    }
                    if let Some(calls) = &msg.tool_calls {
                        for c in calls {
                            blocks.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.input}));
                        }
                    }
                    if blocks.is_empty() {
                        blocks.push(json!({"type": "text", "text": "(пусто)"}));
                    }
                    out.push(json!({"role": "assistant", "content": blocks}));
                }
                "user" => {
                    flush_results(&mut out, &mut acc);
                    if msg.images.is_empty() {
                        out.push(json!({"role": "user", "content": msg.content}));
                    } else {
                        // Anthropic не принимает data URL: image — отдельный
                        // блок с media_type + чистым base64.
                        let mut blocks: Vec<Value> = Vec::new();
                        if !msg.content.is_empty() {
                            blocks.push(json!({"type": "text", "text": msg.content}));
                        }
                        for img in &msg.images {
                            let (mime, data) = split_image_data(img);
                            blocks.push(json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": mime,
                                    "data": data,
                                },
                            }));
                        }
                        out.push(json!({"role": "user", "content": blocks}));
                    }
                }
                _ => {} // system уходит отдельным полем
            }
        }
        flush_results(&mut out, &mut acc);
        out
    }

    fn base_body(&self, messages: &[Value], system: Option<&str>, tools: &[Value], stream: bool) -> Value {
        use serde_json::json;
        let mut body = json!({
            "model": self.config.model,
            "max_tokens": self.config.max_tokens,
            "messages": messages,
            "stream": stream,
        });
        if let Some(s) = system {
            // PROMPT CACHING (#4): системный промпт стабилен между ходами —
            // помечаем ephemeral-кэш Anthropic, чтобы не платить полную
            // цену обработки ядра на каждом запросе.
            body["system"] = json!([{
                "type": "text",
                "text": s,
                "cache_control": {"type": "ephemeral"},
            }]);
        }
        if !tools.is_empty() {
            let conv: Vec<Value> = tools.iter().map(|t| {
                let f = &t["function"];
                json!({
                    "name": f["name"],
                    "description": f["description"],
                    "input_schema": f["parameters"],
                })
            }).collect();
            body["tools"] = json!(conv);
            body["tool_choice"] = json!({"type": "auto"});
        }
        body
    }

    /// Разбор content[] ответа/аккумулированных блоков.
    fn parse_blocks(content: &[Value]) -> (String, Vec<ToolUseBlock>) {
        let mut text = String::new();
        let mut calls = Vec::new();
        for b in content {
            match b.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                        text.push_str(t);
                    }
                }
                Some("tool_use") => {
                    calls.push(ToolUseBlock {
                        id: b.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string(),
                        name: b.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
                        input: b.get("input").cloned().unwrap_or_else(|| serde_json::json!({})),
                    });
                }
                _ => {}
            }
        }
        (text, calls)
    }

    async fn send_once(&self, body: Value) -> Result<LLMResponse, LLMError> {
        let resp = self.auth(self.client.post(self.endpoint())).json(&body).send().await?;
        let status = resp.status();
        let data: Value = resp.json().await?;
        if !status.is_success() {
            let m = data.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("unknown");
            return Err(LLMError::Api(format!("Anthropic HTTP {status}: {m}")));
        }
        let arr = data.get("content").and_then(|c| c.as_array()).cloned().unwrap_or_default();
        let (content, tool_use_blocks) = Self::parse_blocks(&arr);
        let mut usage = HashMap::new();
        if let Some(u) = data.get("usage").and_then(|u| u.as_object()) {
            for (k, v) in u {
                if let Some(n) = v.as_u64() { usage.insert(k.clone(), n); }
            }
        }
        Ok(LLMResponse {
            content,
            stop_reason: data.get("stop_reason").and_then(|s| s.as_str()).unwrap_or("stop").to_string(),
            usage,
            model: data.get("model").and_then(|m| m.as_str()).unwrap_or(&self.config.model).to_string(),
            tool_use_blocks,
        })
    }
}

#[async_trait::async_trait]
impl LLMClient for AnthropicClient {
    async fn complete(&self, messages: &[LLMMessage], system: Option<&str>) -> Result<LLMResponse, LLMError> {
        let msgs = Self::build_messages(messages);
        self.send_once(self.base_body(&msgs, system, &[], false)).await
    }

    async fn complete_with_tools(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
    ) -> Result<LLMResponse, LLMError> {
        let msgs = Self::build_messages(messages);
        self.send_once(self.base_body(&msgs, system, tools, false)).await
    }

    /// Стриминг: читаем SSE; текст отдаём в on_text по мере прихода,
    /// аргументы tool_use собираем из partial_json кусочков.
    async fn complete_with_tools_stream(
        &self,
        messages: &[LLMMessage],
        tools: &[Value],
        system: Option<&str>,
        on_text: std::sync::Arc<dyn Fn(String) + Send + Sync + 'static>,
    ) -> Result<LLMResponse, LLMError> {
        use futures_util::StreamExt;
        let msgs = Self::build_messages(messages);
        let resp = self.auth(self.client.post(self.endpoint()))
            .json(&self.base_body(&msgs, system, tools, true))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let t = resp.text().await.unwrap_or_default();
            return Err(LLMError::Api(format!("Anthropic HTTP {status}: {}", crate::truncate_chars(&t, 300))));
        }

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut text_all = String::new();
        // Аккумуляторы tool_use по индексам блоков.
        let mut call_ids: std::collections::HashMap<i64, String> = Default::default();
        let mut call_names: std::collections::HashMap<i64, String> = Default::default();
        let mut call_args: std::collections::HashMap<i64, String> = Default::default();

        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(300), stream.next()).await {
                Ok(Some(Ok(chunk))) => buf.push_str(&String::from_utf8_lossy(&chunk)),
                Ok(Some(Err(e))) => return Err(LLMError::Http(e)),
                Ok(None) | Err(_) => break,
            }
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..pos + 1);
                let Some(payload) = line.strip_prefix("data:") else { continue };
                let payload = payload.trim();
                if payload.is_empty() || payload == "[DONE]" { continue; }
                let Ok(ev) = serde_json::from_str::<Value>(payload) else { continue };
                match ev.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                    "content_block_start" => {
                        if let Some(b) = ev.pointer("/content_block") {
                            let idx = ev.get("index").and_then(|i| i.as_i64()).unwrap_or(0);
                            if b.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                                call_ids.insert(idx, b.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string());
                                call_names.insert(idx, b.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string());
                                call_args.insert(idx, String::new());
                            }
                        }
                    }
                    "content_block_delta" => {
                        let idx = ev.get("index").and_then(|i| i.as_i64()).unwrap_or(0);
                        if let Some(d) = ev.get("delta") {
                            match d.get("type").and_then(|t| t.as_str()) {
                                Some("text_delta") => {
                                    if let Some(t) = d.get("text").and_then(|t| t.as_str()) {
                                        text_all.push_str(t);
                                        on_text(t.to_string());
                                    }
                                }
                                Some("input_json_delta") => {
                                    if let Some(p) = d.get("partial_json").and_then(|p| p.as_str()) {
                                        call_args.entry(idx).or_default().push_str(p);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut tool_use_blocks = Vec::new();
        for (idx, id) in &call_ids {
            tool_use_blocks.push(ToolUseBlock {
                id: id.clone(),
                name: call_names.get(idx).cloned().unwrap_or_default(),
                input: serde_json::from_str(call_args.get(idx).map(|s| s.as_str()).unwrap_or("{}"))
                    .unwrap_or_else(|_| serde_json::json!({})),
            });
        }
        Ok(LLMResponse {
            content: text_all,
            stop_reason: "stop".to_string(),
            usage: HashMap::new(),
            model: self.config.model.clone(),
            tool_use_blocks,
        })
    }
}

#[cfg(test)]
mod image_serialization_tests {
    use super::*;

    fn cfg() -> LLMConfig {
        LLMConfig {
            provider: LLMProvider::OpenAI,
            model: "test".into(),
            api_key: None,
            base_url: None,
            temperature: 0.0,
            max_tokens: 64,
            stream: false,
            extra_headers: HashMap::new(),
            extra_body: None,
        }
    }

    fn data_url() -> String {
        "data:image/png;base64,QUJD".to_string()
    }

    #[test]
    fn ollama_receives_raw_base64() {
        let msgs = vec![LLMMessage::user_with_images(
            "что на фото?".into(),
            vec![data_url()],
        )];
        let out = OllamaClient::build_ollama_messages(&msgs, None);
        assert_eq!(out[0]["role"], "user");
        assert_eq!(out[0]["images"][0], "QUJD");
        assert_eq!(out[0]["content"], "что на фото?");
    }

    #[test]
    fn openai_receives_image_url_parts() {
        let client = OpenAICompatibleClient::new(cfg());
        let msgs = vec![LLMMessage::user_with_images(
            "что на фото?".into(),
            vec![data_url()],
        )];
        let out = client.build_messages(&msgs, None);
        let content = out[0]["content"].as_array().expect("content array");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image_url");
        assert_eq!(content[1]["image_url"]["url"], data_url());
    }

    #[test]
    fn anthropic_receives_base64_image_block() {
        let msgs = vec![LLMMessage::user_with_images(
            "что на фото?".into(),
            vec![data_url()],
        )];
        let out = AnthropicClient::build_messages(&msgs);
        let content = out[0]["content"].as_array().expect("content array");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], "QUJD");
    }

    #[test]
    fn plain_messages_stay_strings() {
        let client = OpenAICompatibleClient::new(cfg());
        let out = client.build_messages(&[LLMMessage::user("привет".into())], None);
        assert_eq!(out[0]["content"], "привет");
    }

    fn nvidia_cfg() -> LLMConfig {
        LLMConfig {
            provider: LLMProvider::Nvidia,
            model: NVIDIA_DEFAULT_MODEL.into(),
            api_key: None,
            base_url: Some(NVIDIA_RELAY_URL.into()),
            temperature: 0.2,
            max_tokens: 512,
            stream: false,
            extra_headers: HashMap::new(),
            extra_body: None,
        }
    }

    #[test]
    fn workers_dev_host_is_detected() {
        let host = reqwest::Url::parse(NVIDIA_RELAY_URL).unwrap();
        assert!(is_workers_dev_host(host.host_str().unwrap()));
        assert!(!is_workers_dev_host("integrate.api.nvidia.com"));
    }

    #[test]
    fn nvidia_relay_disables_thinking_by_default() {
        let mut client_cfg = nvidia_cfg();
        client_cfg.extra_body = None;
        let client = OpenAICompatibleClient::new(client_cfg);
        let mut body = serde_json::json!({"model": NVIDIA_DEFAULT_MODEL});
        client.apply_nvidia_thinking_default(&mut body);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
    }

    #[test]
    fn extra_body_can_override_thinking_flag() {
        let mut cfg = nvidia_cfg();
        cfg.extra_body = Some(serde_json::json!({
            "chat_template_kwargs": {"enable_thinking": true}
        }));
        let client = OpenAICompatibleClient::new(cfg);
        let mut body = serde_json::json!({"model": NVIDIA_DEFAULT_MODEL});
        client.apply_nvidia_thinking_default(&mut body);
        client.merge_profile_extra_body(&mut body);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
    }

    #[test]
    fn reasoning_fallback_returns_last_nonempty_line() {
        assert_eq!(
            fallback_reasoning_line("шаг 1\n\nшаг 2\n  итог  \n"),
            Some("итог".to_string())
        );
        assert_eq!(fallback_reasoning_line("   \n"), None);
    }
}
