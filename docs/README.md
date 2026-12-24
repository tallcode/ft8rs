# Documentation

**ft8rs** is the Rust FT8 and FT4 decoding library. **ft8.rs** is the receive-only
application built on it. Its command-line companion is `ft8rs-cli`.

| Task | Start here |
|---|---|
| Build or launch the application | [Project overview](../README.md#build-and-start) |
| Select a mode, set up audio or compare UDP reports | [ft8.rs usage](USAGE.md) · [FT4 reception](USAGE.md#ft4-reception) |
| Enable optional FT8 Hybrid NN recovery | [Local model setup](USAGE.md#optional-nn-recovery-for-ft8-hybrid) · [Library configuration](../crates/ft8rs-core/README.md#optional-ft8-hybrid-neural-recovery) |
| Integrate the library | [Installation](../crates/ft8rs-core/README.md#install) · [FT4 stream](../crates/ft8rs-core/README.md#ft4-stream-decoding) · [WSJT-X facade](../crates/ft8rs-core/README.md#wsjt-x-facade-methods) |
| Check the published WSJT-X facade | [API reference](https://docs.rs/ft8rs/latest/ft8rs/wsjtx/) |
| Maintain, validate or package the workspace | [Development](DEVELOPMENT.md) |

## Decoder architecture

The [decoder guide](decoders/README.md) compares slot timing, profile selection,
delivery and live deadlines in both modes. Each profile page links to the
maintenance rules beside its implementation. The guide and profile pages
are in Chinese.

| Profile | Topic |
|---|---|
| [WSJT-X](decoders/WSJTX.md) | FT8 and FT4 facade and native receive windows |
| [JTDX](decoders/JTDX.md) | Mode-specific settings, runtime CallDB and geographic filtering |
| [WSJT-X+](decoders/WSJTX_PLUS.md) | Compatibility recovery, candidate and window retries |
| [Hybrid](decoders/HYBRID.md) | Session isolation, cancellation and duplicate handling |
| [FT4 Hybrid + exp](decoders/HYBRID_EXP.md) | Optional searches, frequency correction and source markers |
| [DX](decoders/DX.md) | FT8 target context and mode restrictions |
