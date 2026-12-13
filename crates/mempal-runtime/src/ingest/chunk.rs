pub fn chunk_text(text: &str, window: usize, overlap: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || window == 0 {
        return Vec::new();
    }
    debug_assert!(overlap < window);
    let overlap = overlap.min(window.saturating_sub(1));
    let chars: Vec<char> = trimmed.chars().collect();
    let (mut chunks, mut start) = (Vec::new(), 0usize);

    while start < chars.len() {
        let mut end = (start + window).min(chars.len());
        if end < chars.len() {
            if let Some(split) = chars[start..end]
                .iter()
                .rposition(|c| matches!(c, '\n' | ' ' | '\t'))
                .filter(|&s| s > window / 2)
            {
                end = start + split + 1;
            }
        }
        let chunk = chars[start..end]
            .iter()
            .collect::<String>()
            .trim()
            .to_string();
        if !chunk.is_empty() {
            chunks.push(chunk);
        }
        if end == chars.len() {
            break;
        }
        let next = end.saturating_sub(overlap);
        start = if next <= start { end } else { next };
    }
    chunks
}

pub fn chunk_conversation(transcript: &str) -> Vec<String> {
    let (mut chunks, mut current) = (Vec::new(), Vec::new());
    for line in transcript.lines() {
        if line.starts_with("> ") && !current.is_empty() {
            chunks.push(current.join("\n"));
            current.clear();
        }
        if !line.trim().is_empty() || !current.is_empty() {
            current.push(line);
        }
    }
    if !current.is_empty() {
        chunks.push(current.join("\n"));
    }
    chunks
}
