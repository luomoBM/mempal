#![forbid(unsafe_code)]
#![warn(clippy::all)]

#[cfg(feature = "rest")]
pub mod api;

pub use mempal_runtime::{
    aaak, adoption_analytics, brief, context, cowork, doctor, embed, factcheck, field_taxonomy,
    ingest, knowledge_anchor, knowledge_card_backfill, knowledge_card_lifecycle,
    knowledge_card_retrieval, knowledge_distill, knowledge_gate, knowledge_lifecycle, longmemeval,
    path_filter, projects, search,
};

pub mod mcp {
    pub use mempal_mcp_server::MempalMcpServer;
}

pub mod core {
    pub use mempal_agent_memory::{anchor, types};
    pub use mempal_mcp_protocol as protocol;
    pub use mempal_runtime::core::{config, phase3, utils};
    pub use mempal_store_sqlite as db;
}

#[cfg(test)]
mod protocol_tests {
    use crate::core::protocol::{MCP_INSTRUCTIONS, MEMORY_PROTOCOL};

    #[test]
    fn test_protocol_mentions_partner_awareness_and_decision_capture() {
        for needle in [
            "8. PARTNER AWARENESS",
            "9. DECISION CAPTURE",
            "mempal_cowork with action=\"peek_partner\"",
            "action=\"session_peek\"",
            "same-tool",
            "cwd",
        ] {
            assert!(MEMORY_PROTOCOL.contains(needle), "missing {needle}");
        }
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
