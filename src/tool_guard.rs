//! Защита хода от деградации: детектор зацикливания агента (doom-loop)
//! и выгрузка больших выводов инструментов на диск.
//!
//! Два источника:
//! - **doom_loop** opencode: N одинаковых вызовов инструмента подряд —
//!   признак зацикливания модели (жжёт токены и время; у Гефеста лимит
//!   хода 50 итераций, каждая с полным контекстом). Здесь: вызовы с
//!   ИДЕНТИЧНЫМИ (имя + аргументы) выполняются максимум `DOOM_LOOP_LIMIT`
//!   раз подряд, дальше вызов НЕ выполняется, модели уходит внятная
//!   ошибка с подсказкой изменить подход.
//! - **tool-output вне контекста** opencode: большой вывод инструмента не
//!   тащится в контекст целиком — голова+хвост в сообщении, полный текст
//!   в файле (`~/.hephaestus/tool-output/`), путь указан модели. Полный
//!   вывод остаётся доступен (человек/file_read), контекст не раздувается.


/// Сколько ИДЕНТИЧНЫХ вызовов подряд выполняются прежде, чем детектор
/// начнёт блокировать (1-й, 2-й, 3-й — выполняются; 4-й идентичный — нет).
pub const DOOM_LOOP_LIMIT: usize = 1;
/// Максимум вызовов одного и того же инструмента (даже с разными аргументами)
/// за один ход `Agent::chat`, чтобы модель не уходила в бесконечный перебор.
pub const MAX_SAME_TOOL_PER_TURN: usize = 8;
/// Общий лимит ВСЕХ вызовов инструментов суммарно за один ход `Agent::chat`.
pub const MAX_TOTAL_TOOLS_PER_TURN: usize = 15;

/// Порог выгрузки вывода на диск (в символах, не байтах — кириллица).
pub const OFFLOAD_THRESHOLD: usize = 12_000;
/// Голова вывода, остающаяся в контексте.
pub const KEEP_HEAD: usize = 4_000;
/// Хвост вывода, остающийся в контексте (конец часто важнее — итоги).
pub const KEEP_TAIL: usize = 2_000;

fn env_limit(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|v| *v > 0)
}

/// Лимит идентичных вызовов (имя + аргументы) в одном ходе.
/// Переопределяется HEPHAESTUS_DOOM_LOOP_LIMIT (>=1).
/// Наблюдательные инструменты (screen_capture/window_list/computer_info)
/// не имеют побочных эффектов: в цикле computer use «батч → снимок →
/// проверка → правка → снимок» повторный снимок ТОГО ЖЕ региона после
/// правки — штатная проверка результата, а не зацикливание.
pub fn doom_loop_limit(name: &str) -> usize {
    if let Some(v) = env_limit("HEPHAESTUS_DOOM_LOOP_LIMIT") {
        return v;
    }
    if matches!(
        name,
        "screen_capture" | "window_list" | "computer_info" | "computer_observe" | "clipboard_get"
    ) {
        12
    } else {
        DOOM_LOOP_LIMIT
    }
}

/// Максимум вызовов одного инструмента за ход (HEPHAESTUS_MAX_SAME_TOOL_PER_TURN).
fn max_same_tool_per_turn() -> usize {
    env_limit("HEPHAESTUS_MAX_SAME_TOOL_PER_TURN").unwrap_or(MAX_SAME_TOOL_PER_TURN)
}

/// Общий лимит вызовов за ход (HEPHAESTUS_MAX_TOTAL_TOOLS_PER_TURN).
fn max_total_tools_per_turn() -> usize {
    env_limit("HEPHAESTUS_MAX_TOTAL_TOOLS_PER_TURN").unwrap_or(MAX_TOTAL_TOOLS_PER_TURN)
}

/// Only these tools are side-effect free and therefore safe to run alongside
/// other calls from the same model response. Everything else is serialized in
/// model order: a conservative default prevents write→read and git/db races.
pub fn can_run_in_parallel(name: &str) -> bool {
    matches!(
        name,
        "file_read" | "file_exists" | "glob" | "grep" | "web_fetch" | "web_search"
            | "db_connections" | "todo_read" | "skill_list" | "skill_find"
            | "background_status" | "background_list" | "agent_status" | "agent_result"
            | "window_list" | "clipboard_get"
    )
}

/// Детектор зацикливания в рамках ОДНОГО хода (`Agent::chat`). Кросс-ход
/// не считает: модель вправе повторить вызов в новом ходе после анализа.
pub struct DoomLoopDetector {
    /// (имя инструмента, аргументы, успешен ли вызов). Вызов, который
    /// завершился ошибкой (например, валидация батча не прошла), не должен
    /// блокировать исправленную повторную попытку: иначе модель навсегда
    /// застревает на одной и той же ошибке («doom-loop» на ошибочном вызове).
    recent: Vec<(String, String, bool)>,
}

impl Default for DoomLoopDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl DoomLoopDetector {
    pub fn new() -> Self {
        Self { recent: Vec::new() }
    }

    /// Отметить последний вызов как завершившийся ошибкой — он не считается
    /// повтором для doom-loop (но учитывается в общем лимите вызовов хода).
    pub fn note_failure(&mut self, name: &str, args: &serde_json::Value) {
        let key = args.to_string();
        if let Some(slot) = self
            .recent
            .iter_mut()
            .rev()
            .find(|(n, k, ok)| *ok && n == name && *k == key)
        {
            slot.2 = false;
        }
    }

    /// Проверить вызов ДО выполнения. Ok — выполнять; Err(объяснение) —
    /// НЕ выполнять, отдать модели текст ошибки.
    pub fn check(&mut self, name: &str, args: &serde_json::Value) -> Result<(), String> {
        let max_total = max_total_tools_per_turn();
        if self.recent.len() >= max_total {
            return Err(format!(
                "Защита от зацикливания: достигнут общий лимит {max_total} вызовов инструментов за один ход. Немедленно останови вызовы и сформируй финальный ответ пользователю из уже собранных данных."
            ));
        }
        let key = (name.to_string(), args.to_string());
        // Считаем успешные идентичные вызовы в рамках всего текущего хода
        // (даже если между ними были другие). Ошибочные вызовы не в счёт.
        let same_exact = self
            .recent
            .iter()
            .filter(|(n, k, ok)| *ok && n == name && *k == key.1)
            .count()
            + 1;
        let limit = doom_loop_limit(name);
        if same_exact > limit {
            return Err(format!(
                "Защита от зацикливания (doom-loop): вызов `{name}` с ИДЕНТИЧНЫМИ аргументами уже выполнялся в этом ходе                  (лимит {limit}). Его результат уже есть в истории выше — не повторяй тот же запрос,                  проанализируй полученные данные или ответь пользователю."
            ));
        }
        let same_tool = self.recent.iter().filter(|(n, _, _)| n == name).count() + 1;
        let max_same = max_same_tool_per_turn();
        if same_tool > max_same {
            return Err(format!(
                "Защита от зацикливания: инструмент `{name}` вызван уже {} раз за один ход (лимит {max_same}).                  Останови перебор, сделай вывод из уже собранных данных и ответь пользователю.",
                same_tool - 1
            ));
        }
        self.recent.push((key.0, key.1, true));
        Ok(())
    }
}

/// Каталог для выгрузки больших выводов. Единая точка: всегда
/// $HEPHAESTUS_HOME/tool-output через bootstrap (абсолютный путь,
/// как state.db и логи) — иначе при отсутствии env уезжал в реальный
/// ~/.hephaestus даже при изолированном home.
pub fn tool_output_dir() -> std::path::PathBuf {
    crate::bootstrap::hephaestus_temp_dir().join("tool-output")
}

/// Безопасное имя файла из call_id (call_xxx от провайдеров — ASCII, но
/// custom-адаптер мог сгенерировать иное; чистим до [A-Za-z0-9_-]).
fn sanitize_file_stem(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if s.is_empty() { "call".to_string() } else { crate::truncate_chars(&s, 64) }
}

/// Обрезать вывод инструмента для контекста. Короткий — как есть;
/// длинный: полный текст → файл, в контекст голова + маркер + хвост.
pub fn bound_tool_output(call_id: &str, output: &str) -> String {
    let len = output.chars().count();
    if len <= OFFLOAD_THRESHOLD {
        return output.to_string();
    }
    let dir = tool_output_dir();
    let file = dir.join(format!("{}.txt", sanitize_file_stem(call_id)));
    let write_result = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&file, output));
    let head: String = output.chars().take(KEEP_HEAD).collect();
    let tail: String = {
        let skip = len.saturating_sub(KEEP_TAIL);
        output.chars().skip(skip).collect()
    };
    match write_result {
        Ok(_) => format!(
            "{head}\n\n…[вывод обрезан: всего {len} символов; ПОЛНЫЙ вывод сохранён в файл {} — прочитай нужный фрагмент file_read-ом, не тащи весь]…\n\n{tail}",
            file.display()
        ),
        Err(e) => format!(
            "{head}\n\n…[вывод обрезан: всего {len} символов; файл сохранить не удалось: {e}]…\n\n{tail}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doom_loop_allows_up_to_limit_then_blocks() {
        let mut d = DoomLoopDetector::new();
        let args = serde_json::json!({"command": "ls"});
        for i in 0..DOOM_LOOP_LIMIT {
            assert!(d.check("bash", &args).is_ok(), "вызов #{i} должен выполняться");
        }
        let err = d.check("bash", &args).unwrap_err();
        assert!(err.contains("doom-loop") || err.contains("зацикливание"));
        // Другой вызов — не блокируется.
        assert!(d.check("file_read", &serde_json::json!({"file_path": "x"})).is_ok());
    }

    #[test]
    fn doom_loop_blocks_non_consecutive_duplicates_in_same_turn() {
        let mut d = DoomLoopDetector::new();
        let a = serde_json::json!({"command": "ls"});
        let b = serde_json::json!({"command": "pwd"});
        assert!(d.check("bash", &a).is_ok());
        assert!(d.check("bash", &b).is_ok());
        // Повтор `a` даже после `b` в рамках одного хода блокируется.
        assert!(d.check("bash", &a).is_err());
    }

    #[test]
    fn failed_call_does_not_block_corrected_retry() {
        // Валидационная ошибка батча не должна навсегда блокировать
        // повторную попытку с тем же вызовом (модель исправила контекст).
        let mut d = DoomLoopDetector::new();
        let bad = serde_json::json!({"steps": [{"action": "type", "text": ""}]});
        assert!(d.check("computer_batch", &bad).is_ok());
        d.note_failure("computer_batch", &bad);
        assert!(d.check("computer_batch", &bad).is_ok(), "после ошибки повтор разрешён");
        // Успешный повтор уже считается и блокируется согласно лимиту.
        d.note_failure("computer_batch", &bad);
        assert!(d.check("computer_batch", &bad).is_ok());
        // Заблокированный вызов не должен снимать блокировку (иначе цикл).
        assert!(d.check("computer_batch", &bad).is_err());
        assert!(d.check("computer_batch", &bad).is_err());
    }

    #[test]
    fn observation_tools_may_repeat_same_capture() {
        // screen_capture того же региона после правки — штатная проверка.
        let mut d = DoomLoopDetector::new();
        let args = serde_json::json!({"region": {"x": 2380, "y": 400}, "question": "Count?"});
        for _ in 0..3 {
            assert!(d.check("screen_capture", &args).is_ok());
        }
        // bash по-прежнему ограничен DOOM_LOOP_LIMIT.
        let mut d2 = DoomLoopDetector::new();
        let b = serde_json::json!({"command": "ls"});
        for _ in 0..DOOM_LOOP_LIMIT {
            assert!(d2.check("bash", &b).is_ok());
        }
        assert!(d2.check("bash", &b).is_err());
    }

    #[test]
    fn only_known_reads_are_parallel_safe() {
        assert!(can_run_in_parallel("file_read"));
        assert!(can_run_in_parallel("grep"));
        assert!(!can_run_in_parallel("file_write"));
        assert!(!can_run_in_parallel("bash"));
        assert!(!can_run_in_parallel("db_query"));
    }

    #[test]
    fn short_output_passes_through() {
        assert_eq!(bound_tool_output("c1", "привет"), "привет");
    }

    #[test]
    fn long_output_offloaded_to_file() {
        // Тест меняет процессный env — берём общий тестовый лок.
        let _guard = crate::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Гарантируем изолированный каталог: HEPHAESTUS_HOME читается на
        // каждый вызов.
        let tmp = std::env::temp_dir().join(format!("hefest-toolout-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("HEPHAESTUS_HOME", &tmp);

        let big = "ж".repeat(OFFLOAD_THRESHOLD + 500);
        let out = bound_tool_output("call_test_1", &big);
        assert!(out.contains("вывод обрезан"));
        assert!(out.contains("call_test_1.txt"));
        // Голова+хвост на месте.
        assert!(out.contains("жжжж"));
        let expected_file = tool_output_dir().join("call_test_1.txt");
        let full = std::fs::read_to_string(&expected_file).unwrap();
        assert_eq!(full.chars().count(), OFFLOAD_THRESHOLD + 500);

        std::env::remove_var("HEPHAESTUS_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sanitize_handles_weird_ids() {
        use std::collections::HashMap;
        let mut map: HashMap<String, &str> = HashMap::new();
        map.insert("a/b c".to_string(), "a_b_c");
        for (raw, clean) in map {
            assert_eq!(sanitize_file_stem(&raw), clean);
        }
    }
}
