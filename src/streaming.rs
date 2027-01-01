//! Streaming Response — эмуляция потоковой выдачи ответа LLM.
//! Порт `streaming.py` (итерация 6). Настоящий потоковый HTTP-клиент
//! Ollama и `complete_streaming()` удалены как мёртвый код: основной
//! цикл `Agent::chat()` всегда использует `complete_with_tools()`
//! (нужно для нативного tool calling), а токен-за-токеном стриминг с
//! параллельным выполнением инструментов требует переписывания цикла.
//! Остался только `stream_emulated()` — им пользуется main.rs, чтобы
//! показать уже готовый ответ частями.

use std::time::Duration;

/// Разбить готовый текст на чанки по `chunk_size` слов и "проиграть" их
/// вызывающему коду с искусственной задержкой — эмуляция streaming для
/// провайдеров без нативной потоковой выдачи (см. заголовок файла).
pub async fn stream_emulated<F: FnMut(&str)>(text: &str, chunk_size: usize, mut on_chunk: F) {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return;
    }
    let mut i = 0;
    while i < words.len() {
        let end = (i + chunk_size).min(words.len());
        let mut chunk = words[i..end].join(" ");
        if end < words.len() {
            chunk.push(' ');
        }
        on_chunk(&chunk);
        tokio::time::sleep(Duration::from_millis(50)).await;
        i = end;
    }
}

