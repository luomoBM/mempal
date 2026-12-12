#![warn(clippy::all)]

pub use mempal_mcp_protocol::{DEFAULT_IDENTITY_HINT, MCP_INSTRUCTIONS, MEMORY_PROTOCOL};

#[cfg(test)]
mod tests {
    use super::{MCP_INSTRUCTIONS, MEMORY_PROTOCOL};

    #[test]
    fn test_protocol_mentions_partner_awareness_and_decision_capture() {
        assert!(
            MEMORY_PROTOCOL.contains("8. PARTNER AWARENESS"),
            "MEMORY_PROTOCOL must include Rule 8 PARTNER AWARENESS"
        );
        assert!(
            MEMORY_PROTOCOL.contains("9. DECISION CAPTURE"),
            "MEMORY_PROTOCOL must include Rule 9 DECISION CAPTURE"
        );
        assert!(
            MEMORY_PROTOCOL.contains("mempal_cowork with action=\"peek_partner\""),
            "MEMORY_PROTOCOL must mention mempal_cowork action=peek_partner"
        );
        assert!(
            MEMORY_PROTOCOL.contains("action=\"session_peek\""),
            "MEMORY_PROTOCOL must mention mempal_cowork action=session_peek"
        );
        assert!(
            MEMORY_PROTOCOL.contains("same-tool") && MEMORY_PROTOCOL.contains("cwd"),
            "MEMORY_PROTOCOL must distinguish explicit same-tool session reads"
        );
    }

    #[test]
    fn test_reexported_protocol_matches_six_tool_online_boundary() {
        assert!(MCP_INSTRUCTIONS.len() <= 2000);
        assert!(!MEMORY_PROTOCOL.contains("11. VERIFY BEFORE INGEST"));
        assert!(!MEMORY_PROTOCOL.contains("fact_check"));
        for removed in ["mempal_knowledge", "mempal_graph", "mempal_phase3"] {
            assert!(!MEMORY_PROTOCOL.contains(removed));
            assert!(!MCP_INSTRUCTIONS.contains(removed));
        }
    }
}
