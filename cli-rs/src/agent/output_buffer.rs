//! Bounded head+tail output capture for shell and tool execution.
//!
//! Prevents runaway commands from exhausting memory or blowing up LLM context windows
//! while preserving both the start (error header / command context) and end (final
//! failure summary / stack trace) of large outputs.

/// Captures up to `head_limit` leading bytes and `tail_limit` trailing bytes.
#[derive(Debug, Clone)]
pub struct BoundedOutputBuffer {
    head_limit: usize,
    tail_limit: usize,
    head: Vec<u8>,
    tail: Vec<u8>,
    total_bytes: usize,
    truncated: bool,
}

impl BoundedOutputBuffer {
    pub fn new(head_limit: usize, tail_limit: usize) -> Self {
        Self {
            head_limit: head_limit.max(64),
            tail_limit: tail_limit.max(64),
            head: Vec::new(),
            tail: Vec::new(),
            total_bytes: 0,
            truncated: false,
        }
    }

    /// Standard 64 KiB total budget (16 KiB head + 48 KiB tail).
    pub fn standard() -> Self {
        Self::new(16 * 1024, 48 * 1024)
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(chunk.len());
        if !self.truncated {
            let remaining_head = self.head_limit.saturating_sub(self.head.len());
            if chunk.len() <= remaining_head {
                self.head.extend_from_slice(chunk);
                return;
            }
            self.head.extend_from_slice(&chunk[..remaining_head]);
            self.truncated = true;
            self.push_tail(&chunk[remaining_head..]);
        } else {
            self.push_tail(chunk);
        }
    }

    fn push_tail(&mut self, bytes: &[u8]) {
        if bytes.len() >= self.tail_limit {
            self.tail.clear();
            self.tail
                .extend_from_slice(&bytes[bytes.len() - self.tail_limit..]);
            return;
        }
        let needed = self.tail.len() + bytes.len();
        if needed > self.tail_limit {
            let drop_count = needed - self.tail_limit;
            self.tail.drain(..drop_count);
        }
        self.tail.extend_from_slice(bytes);
    }

    pub fn is_truncated(&self) -> bool {
        self.truncated && self.total_bytes > self.head.len() + self.tail.len()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Render the captured output as lossy UTF-8 with an explicit truncation marker if omitted.
    pub fn render_lossy(&self) -> String {
        if !self.truncated {
            return String::from_utf8_lossy(&self.head).into_owned();
        }
        let omitted = self
            .total_bytes
            .saturating_sub(self.head.len() + self.tail.len());
        if omitted == 0 {
            let mut combined = Vec::with_capacity(self.head.len() + self.tail.len());
            combined.extend_from_slice(&self.head);
            combined.extend_from_slice(&self.tail);
            return String::from_utf8_lossy(&combined).into_owned();
        }
        format!(
            "{}\n\n... [output truncated: {} bytes omitted of {} total bytes] ...\n\n{}",
            String::from_utf8_lossy(&self.head),
            omitted,
            self.total_bytes,
            String::from_utf8_lossy(&self.tail)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_small_output_verbatim() {
        let mut buf = BoundedOutputBuffer::new(128, 128);
        buf.push(b"hello ");
        buf.push(b"world");
        assert!(!buf.is_truncated());
        assert_eq!(buf.render_lossy(), "hello world");
    }

    #[test]
    fn preserves_head_and_tail_when_overflowing() {
        let mut buf = BoundedOutputBuffer::new(64, 64);
        buf.push(&b"H".repeat(64));
        buf.push(&b"M".repeat(500));
        buf.push(&b"T".repeat(64));
        assert!(buf.is_truncated());
        assert_eq!(buf.total_bytes(), 628);
        let out = buf.render_lossy();
        assert!(out.starts_with(&"H".repeat(64)));
        assert!(out.ends_with(&"T".repeat(64)));
        assert!(out.contains("500 bytes omitted"));
    }
}
