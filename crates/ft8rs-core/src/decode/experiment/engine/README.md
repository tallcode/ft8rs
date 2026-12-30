# FT8 Hybrid component map

Only the [Hybrid session](../../hybrid/mod.rs) creates a live receiver.
[Progressive reception](hybrid/progressive.rs) applies the caller's settings
to the [embedded plan](configs/current.json). It owns the N41 prefix and N47
pending subtraction until the N50 [coordinator](hybrid/cycle.rs) consumes them.
The embedded FT8 plan keeps `branches.exp` and all three terminal recovery
jobs off. Only the private waveform test fixture opts in. The public
`hybrid_experiment` preference belongs to FT4. Never derive live settings from process environment or a replay model.

| Boundary | Implementation | Ownership |
| --- | --- | --- |
| Audio and transforms | [views](receiver/graph/mod.rs), [reuse](reuse.rs) | Read-only inputs with exact identities. Private residuals have distinct identities. |
| Search and alignment | [component registry](foundation/mod.rs), [flow](flow/mod.rs) | Compatible candidates may enter the shared pool. Keep implementation-specific scratch arrays local. |
| Demapping, correction and validation | [radio](receiver/graph/radio/mod.rs), [routes](flow/routes.rs) | Pick implementations by input and output semantics. Keep trials involving native memory on their owner. |
| Native execution | [scheduler](native/scheduler.rs), [partners](hybrid/partners/mod.rs) | Plus, JTDX and AGC have separate mutable sessions. Only native rows may update their memories. |
| Neural execution | [branch](branches/neural.rs), [resources](neural/kit/resources.rs) | Both searches run without a model. Gate and Reference own independent histories. The live session binds its own model path. |
| DX observations | [N50 worker](runtime/mod.rs), [per-lane capture](neural/dx.rs) | Only a DX slot carries a sender and frozen priority points. Each lane borrows them from its input frame. Release them before returning from the worker. |
| Recovery | [cross-cancellation](hybrid/partners/sic.rs), [A7 admission](hybrid/partners/admission.rs) | Work on isolated audio. Display admission has no effect on a native history checkpoint. |
| Publication | [delivery](../../hybrid/delivery.rs) | First callback wins. Stronger carriers and later complete codewords are available for offline inspection. |

## Maintenance

The [target search](../README.md#ft8-dx-target-search) is a one-way
consumer of pre-FEC model outputs. Its sender travels with `Progress`
through `launch_n50`. Keep the sender out of session state, shared
resources, recipes and checkpoints. Ordinary Hybrid passes `None`.

The core build script mounts the private JTDX adapters inside the original
state module to keep private types private. The staged module loads the
unchanged repository sources. Do not edit or rewrite the native files in
the source tree or build output. Check the original path and revision in
each adapter when updating upstream. The geography table encodes the
JTDX chkgrid routine named in its [reader](hybrid/partners/geography/mod.rs).
It supplies one plausibility check for history-only CQ messages.

Use the [capture boundary](capture/mod.rs) and isolated component runners for
replay. Unit tests and the internal `receiver-lab` feature compile the tape
reader, writers, isolated runners and per-trial probes. Keep this feature
disabled in application builds. Live cache identities, in-memory crash recovery
and API diagnostics remain available in the default build. A replay must supply
its own plan, model, stream and matching input identities. Preserve private
state for an entire lane until the next common data type is available.
Keep historical labels and experimental counters out of the public API.

The [eight shared contracts](flow/public.rs) are AudioView, SpectrumView,
PeakObservation, RefinedPeak, IQFrame, SoftFrame, FecResult and VerifiedHit.
Use the same registry and dispatch logic in both builds.

The [blind validator](receiver/graph/fec.rs) compares the fitted Costas
contribution per symbol with half the data contribution per symbol. When it
is lower, reject messages with two unresolved hashes. A phase tracking
candidate with weak pilot support must reproduce the codeword at its fitted
frequency and time. This recheck supplies no independent evidence.
