//! Numeric results and source feedback for typed run_mod_command listeners.
//! The native dispatcher owns parsing, permissions, hook order and cancellation.
use mod_api::{Flow, Text};
use std::cell::Cell;

/// A bounded Brigadier integer in a Command usage. Two colons keep this
/// syntax distinct from registered namespace:path argument types.
pub fn integer(min: i32, max: i32) -> String {
    format!("integer:{min}:{max}")
}

#[doc(hidden)]
pub fn integer_bounds(kind: &str) -> Option<(i32, i32)> {
    let (lo, hi) = kind.strip_prefix("integer:")?.split_once(':')?;
    let min = lo.parse().ok()?;
    let max = hi.parse().ok()?;
    (min <= max).then_some((min, max))
}

pub enum Feedback {
    Success { message: Text, broadcast: bool },
    Failure(Text),
}

pub struct Reply {
    pub result: i32,
    pub feedback: Vec<Feedback>,
}

enum State {
    Outside,
    Open,
    Claimed,
    Finished(Reply),
}

thread_local! {
    static CURRENT: Cell<State> = const { Cell::new(State::Outside) };
}

/// Call only after matching this listener's invocation. The closure runs at
/// most once, with the listener's own host and mod identity. Child commands
/// enter a fresh scope even while this one is executing.
pub fn handle(run: impl FnOnce() -> Reply) -> Flow {
    let state = CURRENT.replace(State::Claimed);
    if !matches!(state, State::Open) {
        CURRENT.set(state);
        return Flow::Continue;
    }
    CURRENT.set(State::Finished(run()));
    Flow::Cancel
}

/// Called by the native operation wrapper, including for nonparticipants.
#[doc(hidden)]
pub fn dispatch<E>(original: impl FnOnce() -> Result<i32, E>) -> Result<(i32, Vec<Feedback>), E> {
    struct Restore(State);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(std::mem::replace(&mut self.0, State::Outside));
        }
    }
    let _restore = Restore(CURRENT.replace(State::Open));
    let value = original()?;
    match CURRENT.replace(State::Outside) {
        State::Finished(reply) => Ok((reply.result, reply.feedback)),
        _ => Ok((value, Vec::new())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_intervals_change_the_parser() {
        for (min, max) in [(i32::MIN, i32::MAX), (-15, 5), (0, 0)] {
            assert_eq!(integer_bounds(&integer(min, max)), Some((min, max)));
        }
        for s in ["integer", "integer:custom", "integer:3:2", "integer:0:2147483648", "text"] {
            assert_eq!(integer_bounds(s), None);
        }
    }

    fn reply(result: i32) -> Reply {
        Reply { result, feedback: vec![Feedback::Failure(Text::literal("inner"))] }
    }

    #[test]
    fn nested_listeners_do_not_replace_the_outer_result() {
        assert!(matches!(handle(|| unreachable!()), Flow::Continue));
        let (value, messages) = dispatch(|| {
            let flow = handle(|| {
                let (inner, feedback) = dispatch(|| {
                    assert!(matches!(handle(|| reply(0)), Flow::Cancel));
                    assert!(matches!(handle(|| unreachable!()), Flow::Continue));
                    Ok::<_, ()>(1)
                }).unwrap();
                assert_eq!(inner, 0);
                assert!(matches!(&feedback[..], [Feedback::Failure(_)]));
                Reply { result: 1, feedback: vec![] }
            });
            assert!(matches!(flow, Flow::Cancel));
            let (other, untouched) = dispatch(|| Ok::<_, ()>(9)).unwrap();
            assert_eq!(other, 9);
            assert!(untouched.is_empty());
            Ok::<_, ()>(1)
        }).unwrap();
        assert_eq!(value, 1);
        assert!(messages.is_empty());
    }

    #[test]
    fn dispatcher_error_or_unwind_discards_the_reply() {
        let result = dispatch(|| {
            handle(|| reply(0));
            Err("unhandled")
        });
        assert!(matches!(result, Err("unhandled")));
        assert!(std::panic::catch_unwind(|| dispatch::<()>(|| {
            handle(|| panic!("listener"));
            Ok(1)
        })).is_err());
        assert!(matches!(handle(|| unreachable!()), Flow::Continue));
    }
}
