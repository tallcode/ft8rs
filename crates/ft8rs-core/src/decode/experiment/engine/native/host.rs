// Hybrid adapters share access to the unchanged private native types.
#[path = "kernel_host.rs"]
mod kernel_host;
#[cfg(any(test, feature = "receiver-lab"))]
#[path = "round_workspace.rs"]
mod round_workspace;
#[path = "session_host.rs"]
mod session_host;
impl crate::native::Jtdx {
    pub(crate) fn register(r: &mut crate::foundation::Registry) {
        kernel_host::b24::register(r);
        kernel_host::b24::ports::decode_helpers::register(r);
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn resume_round(
        s: &mut crate::decode::lib_jtdx::JtdxStreamDecodeSession,
        p: &crate::native::Lane,
        time: &crate::SlotTimestamp,
        cp: &serde_json::Value,
        pcm: Vec<f32>,
        emit: impl FnMut(&crate::stream::session::StreamDecodedWithProvenance) -> Result<(), String>,
    ) -> Result<String, String> {
        session_host::b24::resume(s, p, time, cp, pcm, emit)
    }
    // The B candidate graph provides its own workspace and rank. It gets a
    // single attempt from the exact same kernel used by both stateful lanes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn candidate(
        rank: usize,
        workspace: &mut Ft8bWorkspace,
        cfg: &super::StreamDecodeConfig,
        book: &super::HashCallBook,
        tone: &super::Tone8Tables,
        ap: &super::Ft8ApSet,
        audio: &mut [f32],
        bank: &mut crate::foundation::JBank,
        fresh: bool,
        candidate: super::SyncCandidate,
        ctx: Ft8bCandidateContext,
    ) -> Option<Ft8bDecodeResult> {
        let lane = crate::native::current();
        assert_eq!(lane.label(), "graph/jtdx");
        assert!(!ctx.lsubtract);
        lane.round(ctx.ipass, 0);
        lane.candidate(rank, || {
            kernel_host::b24::decode(
                &lane,
                (0, rank),
                workspace,
                cfg,
                book,
                tone,
                ap,
                audio,
                bank,
                fresh,
                candidate,
                ctx,
            )
        })
    }
    pub(crate) fn build(
        cfg: crate::StreamDecodeConfig,
        p: &crate::native::Lane,
    ) -> crate::decode::lib_jtdx::JtdxStreamDecodeSession {
        session_host::b24::build(cfg, p)
    }
    pub(crate) fn receive(
        s: &mut crate::decode::lib_jtdx::JtdxStreamDecodeSession,
        p: &crate::native::Lane,
        time: &crate::SlotTimestamp,
        pcm: &[f32],
        emit: impl FnMut(&crate::stream::session::StreamDecodedWithProvenance) -> Result<(), String>,
    ) -> Result<Vec<crate::stream::session::StreamDecodedWithProvenance>, String> {
        session_host::b24::receive(s, p, time, pcm, emit)
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn restore(
        s: &mut crate::decode::lib_jtdx::JtdxStreamDecodeSession,
        p: &crate::native::Lane,
        checkpoint: &serde_json::Value,
    ) -> Result<(), String> {
        session_host::b24::restore(s, p, checkpoint)
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn snapshot(
        s: &crate::decode::lib_jtdx::JtdxStreamDecodeSession,
        p: &crate::native::Lane,
    ) -> serde_json::Value {
        session_host::b24::snapshot(s, p)
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn replay_cancel(
        data: &serde_json::Value,
        bits: &[u32],
    ) -> Result<serde_json::Value, String> {
        kernel_host::b24::replay_cancel(data, bits)
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn replay_fec(
        meta: &serde_json::Value,
        bits: &[u32],
    ) -> Result<serde_json::Value, String> {
        kernel_host::b24::replay_fec(meta, bits)
    }
}

impl crate::native::Jtdx {
    pub(crate) fn live_checkpoint(
        owner: &super::super::JtdxStreamDecodeSession,
    ) -> super::super::JtdxCheckpoint {
        super::super::JtdxCheckpoint::Complete(Box::new(owner.history()))
    }
}
