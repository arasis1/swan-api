//! Carry a placement helper's decision across one synchronous item-use callback.
//! Only the official game support module applies it, after other handlers pass.
use mod_api::BlockState;
use std::cell::Cell;

#[derive(Clone, Copy)]
pub struct Request {
    pub pos: [i32; 3],
    pub before: BlockState,
    pub state: BlockState,
}

#[derive(Clone, Copy)]
enum Input { Idle, Waiting, Offered(Request) }

thread_local! {
    static INPUT: Cell<Input> = const { Cell::new(Input::Idle) };
    static PLACING: Cell<Option<[i32; 3]>> = const { Cell::new(None) };
}

// Nested callbacks and unwinding must restore the outer hand and event marker.
struct Restore<'a, T: Copy>(&'a Cell<T>, T);
impl<T: Copy> Drop for Restore<'_, T> {
    fn drop(&mut self) { self.0.set(self.1); }
}

pub fn offer(request: Request) -> bool {
    INPUT.with(|slot| {
        if !matches!(slot.get(), Input::Waiting) { return false; }
        slot.set(Input::Offered(request));
        true
    })
}

pub fn capture<T>(f: impl FnOnce() -> T) -> (T, Option<Request>) {
    INPUT.with(|slot| {
        let _scope = Restore(slot, slot.replace(Input::Waiting));
        let answer = f();
        let request = match slot.get() {
            Input::Offered(r) => Some(r),
            _ => None,
        };
        (answer, request)
    })
}

/// Scope the helper identity to the placement event. Ordinary air is not a marker.
pub fn during_place<T>(pos: [i32; 3], f: impl FnOnce() -> T) -> T {
    PLACING.with(|slot| {
        let _scope = Restore(slot, slot.replace(Some(pos)));
        f()
    })
}

pub fn is_assisted(pos: [i32; 3]) -> bool {
    PLACING.get() == Some(pos)
}

/// A separate placement can be triggered synchronously by a helper listener.
#[doc(hidden)]
pub fn without_helper<T>(f: impl FnOnce() -> T) -> T {
    PLACING.with(|slot| {
        let _scope = Restore(slot, slot.replace(None));
        f()
    })
}
