# JTDX receive paths

The `jtdx` profile follows the receive routines at
`2a0e2bea8c66c9ca94d2ea8034cf83a68cfa40eb`. The [profile dispatcher](../../stream/profile.rs)
uses a dedicated FT8 session or the JTDX implementation of the FT4 receiver.
Keep JTDX's [message tables and FEC](ft8v2/mod.rs) separate from the
[WSJT-X implementation](../lib_wsjtx/README.md). Contest tables, hash handling
and rejection rules can give identical bits different meanings.

## FT8

- [JtdxStreamDecodeSession](mod.rs) applies the high-sensitivity configuration.
  Its 12 kHz input is normalized. Scale by 32768 once when filling the FT8
  sample buffer so that AGC, soft metrics and SNR gates retain native units.
  AGC compensation is off by default and remains a caller choice.
- [Pass selection](ft8_decode.rs), [synchronization](sync8.rs) and
  [candidate processing](ft8b/mod.rs) depend on the evolving residual.
  Preserve pass order, AP and deep-search placement, and the original
  tie-breaking rules. `jtdx_threads` selects logical frequency partitions
  processed serially. It defaults to one, and zero selects automatic splitting.
  The number of partitions can change decodes.
- Each session owns its [mutable state](ft8_mod1.rs), workspaces, hash book,
  tone tables and [history](history.rs). Keep the odd/even memories and
  call-to-time-offset associations local to that session. Never feed a
  recovery result back as a new independent observation.
- [False-decode checks](chkfalse8.rs) include gates from the upstream caller
  as well as its helper. Preserve the distinction between regular/AP and
  FT8S/FT8SD filtering. Optional SWL and Hound configurations need separate
  validation.

## FT4

The [FT4 session](../../stream/ft4.rs) passes its configuration directly to
the [JTDX implementation](ft4/mod.rs) of the [shared FT4 search](../lib_wsjtx/ft4/mod.rs).
The 7.5 s slot contains 90,000 samples. JTDX uses a 73,728-sample buffer,
a 2560-point candidate FFT and its own edge weighting. The FT4 AGC level
estimator accounts for PCM scale internally. Do not apply FT8 input scaling
or FT8 partition logic to this path.

The JTDX state holds its own callsign hash book and running time offset
(`avexdt`). SWL and that offset affect the search ranges. Three blind metrics
precede eligible [AP passes](../lib_wsjtx/ft4/ap.rs). Preserve the default
blank-call cold start, including the fifth pass with masked erasures.
`stophint` limits AP to CQ. A deep search can fall back from belief propagation
to JTDX ordered-statistics decoding. The JTDX CRC check still applies.

Preserve bracket removal, duplicate handling, call checks and possible
two-message expansion in native order. A rejected pass can continue the
search, while the R-grid false-call return ends it. FT4 JTDX callbacks carry
unknown provenance. Hybrid's plain and AGC-compensated branches own separate
books and timing histories.

## Runtime data and limits

[Call lookup](searchcalls.rs) reads the first readable `ALLCALL7.TXT` from
the executable directory, working directory or core manifest directory, in
that order. The process caches the lookup, including an absent database.
With no readable file the membership gate permits the call. Keep the database
version fixed when comparing receiver behavior.

[Grid validation](chkgrid.rs) covers syntax and coarse area checks. It omits
the full callsign-specific geography table and leaves `lwrongcall` false.
Some implausible pairs can therefore survive. Preserve this documented
limitation when maintaining upstream compatibility. Hybrid and DX orchestration
must leave native arithmetic, thresholds, candidate ordering and AP scheduling
unchanged.
