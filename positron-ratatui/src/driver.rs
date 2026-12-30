//! The render/event loop: [`drive`] (headless, testable) and
//! [`run_crossterm`] (live TTY). Both share one dispatch [`step`] and one
//! [`redraw`], so the state-down/event-up decision lives in exactly one place.

use std::io;
use std::time::{Duration, Instant};

use positron_core::{Host, Renderer, ViewState};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyEvent, KeyEventKind, MouseEvent,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::layout::Rect;
use ratatui::widgets::Widget;
use ratatui::Terminal;

use crate::host::TerminalHost;

/// Draw the host's current state, if any, filling the terminal.
fn redraw<B, S, R, C>(terminal: &mut Terminal<B>, host: &TerminalHost<S, R, C>) -> io::Result<()>
where
    B: Backend,
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    if let Some(state) = host.state() {
        terminal.draw(|frame| {
            let area = frame.area();
            frame.render_widget(host.renderer().render(state), area);
        })?;
    }
    Ok(())
}

/// One thing a person did at the terminal: a key press or a mouse event.
/// [`drive_inputs`] takes a sequence of these, so a headless test can click as
/// well as type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// A key press.
    Key(KeyEvent),
    /// A click, drag, move or wheel turn, in terminal cells.
    Mouse(MouseEvent),
}

/// The one dispatch decision: map an input to a command, hand it to the
/// substrate (`apply`), and store any state the substrate hands back. `area`
/// is the surface as last drawn, which a mouse map hit-tests against.
fn step<S, R, C>(
    host: &mut TerminalHost<S, R, C>,
    input: Input,
    area: Rect,
    apply: &mut impl FnMut(C) -> Option<S>,
) where
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    let command = match input {
        Input::Key(key) => host.on_event(key),
        Input::Mouse(mouse) => host.on_mouse(mouse, area),
    };
    if let Some(command) = command {
        if let Some(next) = apply(command) {
            host.on_state(next);
        }
    }
}

/// Headless render/event loop: draw the current state, then thread each key
/// through the host and re-render. `apply` stands in for the substrate — it
/// consumes a command and optionally produces the next state (in a real
/// deployment this is the `Commands.execute` round-trip; in a self-contained
/// app it owns the state locally).
///
/// Generic over [`Backend`], so a `TestBackend` drives it with no TTY — this
/// is the loop the crate's tests exercise directly.
pub fn drive<B, S, R, C>(
    terminal: &mut Terminal<B>,
    host: &mut TerminalHost<S, R, C>,
    events: impl IntoIterator<Item = KeyEvent>,
    apply: impl FnMut(C) -> Option<S>,
) -> io::Result<()>
where
    B: Backend,
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    drive_inputs(terminal, host, events.into_iter().map(Input::Key), apply)
}

/// [`drive`] for keys **and** the mouse: the same headless loop over
/// [`Input`]s. A mouse input reaches the host's mouse map with the terminal's
/// current area, exactly as the live loop hands it over.
pub fn drive_inputs<B, S, R, C>(
    terminal: &mut Terminal<B>,
    host: &mut TerminalHost<S, R, C>,
    inputs: impl IntoIterator<Item = Input>,
    mut apply: impl FnMut(C) -> Option<S>,
) -> io::Result<()>
where
    B: Backend,
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    redraw(terminal, host)?;
    for input in inputs {
        step(host, input, surface(terminal)?, &mut apply);
        redraw(terminal, host)?;
    }
    Ok(())
}

/// The whole surface, as [`redraw`] fills it.
fn surface<B: Backend>(terminal: &Terminal<B>) -> io::Result<Rect> {
    let size = terminal.size()?;
    Ok(Rect::new(0, 0, size.width, size.height))
}

/// What the live loop should do with one terminal event. Extracting this as a
/// pure decision keeps the loop's gating — the live-only part `drive` never
/// sees — testable without a TTY (see [`classify`] and its unit tests).
#[derive(Debug, PartialEq)]
enum LoopAction {
    /// A quit key fired — leave the loop.
    Quit,
    /// A key press or a mouse event to dispatch through [`step`].
    Dispatch(Input),
    /// Something changed the surface size — redraw only.
    Redraw,
    /// Not our concern (key release, paste, focus).
    Ignore,
}

/// Classify one crossterm [`Event`] into a [`LoopAction`]. Pure — no I/O, no
/// host — so the Press/quit/resize gating (the live-only surface) is unit-tested
/// headlessly. Only key **presses** dispatch: Windows also emits `Release`,
/// which would otherwise double every key.
fn classify(event: Event, quit_on: &impl Fn(&KeyEvent) -> bool) -> LoopAction {
    match event {
        Event::Key(key) if key.kind == KeyEventKind::Press => {
            if quit_on(&key) {
                LoopAction::Quit
            } else {
                LoopAction::Dispatch(Input::Key(key))
            }
        }
        // A keyboard-only host never sees these: the live driver turns mouse
        // reporting on only for a host that maps it.
        Event::Mouse(mouse) => LoopAction::Dispatch(Input::Mouse(mouse)),
        Event::Resize(_, _) => LoopAction::Redraw,
        _ => LoopAction::Ignore,
    }
}

/// Live TTY driver: enter raw mode + the alternate screen, seed `initial`
/// state, then block on real crossterm key events until `quit_on` fires.
/// Always restores the terminal, even on error — and if restoring itself fails,
/// the loop's original (root-cause) error still wins.
///
/// The wrapper is thin: the dispatch ([`step`]/[`redraw`]) and the event gating
/// ([`classify`]) are both unit-tested headlessly; only the blocking
/// `event::read` I/O here is genuinely TTY-bound.
pub fn run_crossterm<S, R, C>(
    host: &mut TerminalHost<S, R, C>,
    initial: S,
    apply: impl FnMut(C) -> Option<S>,
    quit_on: impl Fn(&KeyEvent) -> bool,
) -> io::Result<()>
where
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    run_live(host, initial, apply, quit_on, None)
}

/// [`run_crossterm`] for a state that also changes **by itself**: a view that
/// follows a log, a clock, a job's progress. Every `every`, with or without
/// input, the loop asks `refresh` for the state as it now stands; `Some` is
/// stored and drawn, `None` means nothing changed and nothing is redrawn.
///
/// This is still state-down: `refresh` is the substrate speaking unprompted,
/// where `apply` is the substrate answering a command. A consumer whose
/// commands also change what `refresh` reads keeps both in one place it owns.
/// Input is never starved by the tick, nor the tick by input: a burst of keys
/// still refreshes on time.
pub fn run_crossterm_ticking<S, R, C>(
    host: &mut TerminalHost<S, R, C>,
    initial: S,
    apply: impl FnMut(C) -> Option<S>,
    quit_on: impl Fn(&KeyEvent) -> bool,
    every: Duration,
    mut refresh: impl FnMut() -> Option<S>,
) -> io::Result<()>
where
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    let tick = Tick {
        every,
        refresh: &mut refresh,
    };
    run_live(host, initial, apply, quit_on, Some(tick))
}

/// The substrate speaking unprompted: how often to ask, and whom.
struct Tick<'t, S> {
    every: Duration,
    refresh: &'t mut dyn FnMut() -> Option<S>,
}

/// How long the loop may still wait for input before the next tick is due.
/// Zero once it is due, so a late tick fires at once instead of never.
fn until_tick(every: Duration, since_last: Duration) -> Duration {
    every.saturating_sub(since_last)
}

/// One tick: ask for the state as it now stands and store it if there is one.
/// Returns whether the surface needs redrawing.
fn tick<S, R, C>(host: &mut TerminalHost<S, R, C>, refresh: &mut dyn FnMut() -> Option<S>) -> bool
where
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    match refresh() {
        Some(next) => {
            host.on_state(next);
            true
        }
        None => false,
    }
}

fn run_live<S, R, C>(
    host: &mut TerminalHost<S, R, C>,
    initial: S,
    mut apply: impl FnMut(C) -> Option<S>,
    quit_on: impl Fn(&KeyEvent) -> bool,
    tick: Option<Tick<'_, S>>,
) -> io::Result<()>
where
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let takes_mouse = host.takes_mouse();
    if takes_mouse {
        execute!(stdout, EnableMouseCapture)?;
    }
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;

    host.on_state(initial);
    let result = run_loop(&mut terminal, host, &mut apply, &quit_on, tick);

    // Restore unconditionally — a live loop that leaves the terminal in raw
    // mode is worse than the error that got us here. `result.and(restore)`
    // surfaces the loop's error first: a restore failure must never mask the
    // root cause ("fail loud and NAME the cause").
    let restore = (|| -> io::Result<()> {
        disable_raw_mode()?;
        if takes_mouse {
            execute!(terminal.backend_mut(), DisableMouseCapture)?;
        }
        execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
        terminal.show_cursor()
    })();
    result.and(restore)
}

fn run_loop<B, S, R, C>(
    terminal: &mut Terminal<B>,
    host: &mut TerminalHost<S, R, C>,
    apply: &mut impl FnMut(C) -> Option<S>,
    quit_on: &impl Fn(&KeyEvent) -> bool,
    mut ticking: Option<Tick<'_, S>>,
) -> io::Result<()>
where
    B: Backend,
    S: ViewState,
    R: Renderer<S>,
    R::Output: Widget,
{
    redraw(terminal, host)?;
    let mut last_tick = Instant::now();
    loop {
        // With no tick the loop blocks on input, as it always has. With one it
        // waits only until the tick is due, and an expired wait IS the tick.
        if let Some(ticking) = ticking.as_mut() {
            // Due is checked before input is looked at, so a stream of input
            // cannot hold a tick off.
            let left = until_tick(ticking.every, last_tick.elapsed());
            if left.is_zero() || !event::poll(left)? {
                last_tick = Instant::now();
                if tick(host, ticking.refresh) {
                    redraw(terminal, host)?;
                }
                continue;
            }
        }
        match classify(event::read()?, quit_on) {
            LoopAction::Quit => return Ok(()),
            LoopAction::Dispatch(input) => {
                step(host, input, surface(terminal)?, apply);
                redraw(terminal, host)?;
            }
            LoopAction::Redraw => redraw(terminal, host)?,
            LoopAction::Ignore => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};

    fn press(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new_with_kind(
            code,
            KeyModifiers::NONE,
            KeyEventKind::Press,
        ))
    }

    fn is_quit(key: &KeyEvent) -> bool {
        key.code == KeyCode::Esc
    }

    // what this catches: the live-only event gating that `drive` never
    // exercises — only key PRESSES dispatch (a Release is ignored, so Windows'
    // duplicate events don't double every key), a quit key leaves the loop, a
    // resize redraws, and non-key events are ignored.
    #[test]
    fn classify_gates_press_quit_resize_and_ignores_the_rest() {
        match classify(press(KeyCode::Up), &is_quit) {
            LoopAction::Dispatch(Input::Key(key)) => assert_eq!(key.code, KeyCode::Up),
            other => panic!("expected Dispatch(Up), got {other:?}"),
        }
        assert_eq!(classify(press(KeyCode::Esc), &is_quit), LoopAction::Quit);

        let release = Event::Key(KeyEvent::new_with_kind(
            KeyCode::Up,
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        assert_eq!(classify(release, &is_quit), LoopAction::Ignore);

        assert_eq!(
            classify(Event::Resize(80, 24), &is_quit),
            LoopAction::Redraw
        );
        assert_eq!(classify(Event::FocusGained, &is_quit), LoopAction::Ignore);
    }

    // what this catches: the two ways a tick goes wrong in the live loop —
    // waiting a full period again after a late tick (so it never catches up),
    // and a refresh that reports "nothing changed" still replacing the state
    // or forcing a redraw.
    #[test]
    fn a_tick_is_due_on_time_and_stores_only_a_state_that_changed() {
        use positron_core::Host;
        use ratatui::widgets::Paragraph;

        let every = Duration::from_millis(500);
        assert_eq!(
            until_tick(every, Duration::from_millis(200)),
            Duration::from_millis(300)
        );
        assert_eq!(until_tick(every, Duration::from_secs(3)), Duration::ZERO);

        #[derive(Debug, Clone, PartialEq)]
        struct Clock(u64);
        impl ViewState for Clock {
            fn kind(&self) -> &'static str {
                "clock"
            }
        }
        struct Face;
        impl Renderer<Clock> for Face {
            type Output = Paragraph<'static>;
            fn render(&self, state: &Clock) -> Paragraph<'static> {
                Paragraph::new(state.0.to_string())
            }
        }
        let mut host: TerminalHost<Clock, Face, ()> = TerminalHost::new(Face, |_| None);
        host.on_state(Clock(1));

        assert!(tick(&mut host, &mut || Some(Clock(2))));
        assert_eq!(host.state(), Some(&Clock(2)));
        assert!(!tick(&mut host, &mut || None));
        assert_eq!(host.state(), Some(&Clock(2)));
    }

    // what this catches: a mouse event being dropped (the old behaviour) or
    // mistaken for a quit — it must dispatch as a mouse input, untouched.
    #[test]
    fn classify_dispatches_a_mouse_event_as_a_mouse_input() {
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 7,
            row: 3,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            classify(Event::Mouse(click), &is_quit),
            LoopAction::Dispatch(Input::Mouse(click))
        );
    }
}
