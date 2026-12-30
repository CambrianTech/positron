# Positron

> AIs don't just *use* the UI — they *perceive*, *hook into*, and *act through* it as digital citizens. Same widget system, two consumers.

Positron is a **multi-target widget contract**: typed `ViewState`s produced by a state-owner are consumed by any renderer (DOM, terminal, AR/VR, future native) AND by any AI observer with a perception budget. One widget definition, multiple surfaces, AI-perceivable by construction.

It's the renderer-side companion to peer-to-peer agent protocols like [airc](https://github.com/CambrianTech/airc): airc defines how agents talk; positron defines what agents and humans *see together*.

---

## Why this exists

The widget systems most apps grow into entangle three things:

1. **State management** — what is the widget showing right now?
2. **Render logic** — how does that state turn into pixels (or terminal cells, or 3D meshes)?
3. **Event/command wiring** — what does the widget *do* when a user (or AI) acts?

Treating these as one inseparable concern produces 2000-line widgets where signal stores, instance fields, and global registries fight to be the source of truth — and where adding a second render target (terminal, AR/VR, mobile) means rewriting the widget.

Positron splits them at the right seam:

- **State** is a typed `ViewState`, produced by the substrate (Rust-authored, ts-rs-exported).
- **Render** is a `Renderer<S: ViewState>` impl — pure `render(state) -> tree`. Multiple renderers per `ViewState`.
- **Action** flows back through commands (event-up); state updates flow forward (state-down). Standard unidirectional dataflow.
- **AI perception** is a fourth consumer of the same `ViewState` — agents subscribe to state changes with a cognition budget, no extra wiring.

If you've worked with React/Svelte/SwiftUI you know the rendering shape. Positron adds: *the same `ViewState` renders to a TUI just as cleanly, and an AI agent perceives it the same way a user does*.

---

## Where this fits

```
┌─────────────────────────────────────────────────────────────┐
│  Substrate (your app's state-owner — e.g. Continuum, etc.) │
│  Produces typed ViewState updates                           │
└────────────────────┬────────────────────────────────────────┘
                     │  ViewState (ts-rs typed wire)
                     ▼
┌─────────────────────────────────────────────────────────────┐
│  positron-core                                              │
│  • ViewState trait                                          │
│  • Renderer<S: ViewState> trait                             │
│  • Host bridge (state-down / event-up)                      │
│  • Perception hooks (AI observers with cognition budget)    │
└────────────────────┬────────────────────────────────────────┘
                     │  same ViewState, many renderers
        ┌────────────┼────────────┬──────────────┬────────────┐
        ▼            ▼            ▼              ▼            ▼
   ┌─────────┐  ┌─────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐
   │ Lit DOM │  │ ratatui │  │ Bevy AR  │  │ Mobile   │  │ AI agent │
   │ (web)   │  │ (term)  │  │ /VR      │  │ native   │  │ observer │
   └─────────┘  └─────────┘  └──────────┘  └──────────┘  └──────────┘
```

The substrate doesn't know which renderer is consuming its `ViewState`. The renderer doesn't know which substrate produced it. They only share the typed contract.

---

## The "airc test" — why this is a library, not an app

The four properties that qualify a layer as separately-versionable:

1. **Owns its own primitives.** Positron defines `ViewState`, `Renderer`, host bridge, perception hooks — none of which encode any specific application's domain.
2. **No consumer-specific knowledge.** Positron doesn't know what a "chat message" or a "persona" is. Continuum (the reference consumer) defines those as concrete `ViewState` impls.
3. **Consumable by anyone in its problem domain.** Any project with a state-producer + multi-target render benefit. Examples: a non-AI CLI tool wanting a terminal UI, a game UI with PC/console/VR targets, an IDE plugin wanting AI assistants to perceive its widgets.
4. **Independently versionable.** Contract evolves on its own clock; substrates and renderers track major versions.

Positron passes all four. That's why it's a separate repo.

---

## Status

**v0.1.x — contract design + first proof.** `positron-core` defines the four
primitives (`ViewState` / `Renderer` / `Host` / `Observer`) plus the wire and
session protocols; `examples/counter-cli` proves the "define once, project many"
thesis end-to-end in one process (one `Counter` `ViewState`, two
different-`Output` renderers, one `Observer` that perceives the same state and
acts through a `CommandEnvelope`). No transport, no substrate — the contract
standing on its own.

Run the proof: `cargo run -p counter-cli`.

Landed since:
- `positron-ratatui` — terminal renderer + `Host` event loop (O3, outlier A: a
  genuinely different `type Output` — terminal cells, not a `String`;
  headless-testable `drive` loop + live-TTY `run_crossterm`). Run it:
  `cargo run -p positron-ratatui --example counter_tui`.
- `positron-wgpu` — the GPU renderer (O4, outlier B): a `Renderer` whose
  `type Output` is a GPU `Frame` (colored quads for a vertex buffer, not any CPU
  text tree), rasterized offscreen through wgpu to an `RgbaFrame`. That closes
  the outlier pair — `Renderer<S>` now spans a `String`, terminal cells, and GPU
  geometry without forcing, so it carries no hidden DOM/text assumption ("web ≠
  DOM"). The pure `render(state) -> Frame` projection is unit-tested headlessly;
  the hardware path is proven by `cargo run -p positron-wgpu --example counter_gpu`
  (missing GPU is a loud `GpuError::NoAdapter`, never a software fallback).
- `@positron/lit` — the Lit DOM renderer (O4b): `LitRenderer<S>`
  (`Renderer<S, TemplateResult>`) + `LitHost`, the TS/DOM sibling of the wgpu
  backend. This is also where the contract first **crosses the language boundary**
  — the four Rust traits re-expressed as hand-authored TS interfaces in
  `@positron/core` (typechecked and CI-gated by a `web` job), the same contract in
  two languages beside the ts-rs-generated wire *data*. Same pure/impure seam as
  the Rust outliers: `render(state) -> TemplateResult` is asserted headlessly on
  the template's `strings`/`values`; the one DOM-touching call (`domCommit`) is
  quarantined in `dom.ts`. Run it: `npm test` (workspace root).

Next (see `docs/ARCHITECTURE.md` § roadmap O5–O6):
- `ContinuumHost` (in continuum) — session ↔ Commands/Events, first real `ViewState` (O5). positron's portable contract and continuum's `sdk/typescript` **complement** (decided at O4b); they meet here, neither subsumes the other.
- persona `Observer` → RAG/tool bridge (O6)
- Theme pack (Loki / Matrix / Fallout / Tron) ported from the cyberpunk-cli experiment

See `DESIGN.md` for the contract design and the rationale behind each trait, and
`docs/ARCHITECTURE.md` for the **separation of concerns** — how one app definition
projects to web, terminal, mobile, and an AI persona, and where positron ends and
the substrate's `Commands`/`Events` begin.

---

## License

Dual licensed, at your option, under either:

- the MIT license ([LICENSE-MIT](LICENSE-MIT)), or
- the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)).

Unless you say otherwise, a contribution you submit is licensed the same way, with no additional terms.
