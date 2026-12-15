//! Edit selected recipe JSON before the owning load resolves ingredients.
use std::{cell::Cell, io, sync::{Arc, Mutex}};

type Handler = Arc<dyn Fn(&mut [(String, mod_api::serde_json::Value)]) + Send + Sync>;
static HANDLERS: Mutex<Vec<(&'static str, Handler)>> = Mutex::new(Vec::new());
thread_local! { static LOADING: Cell<bool> = const { Cell::new(false) }; }

/// Register once during startup. Handlers run in registration order on each
/// fresh selection. They must not start or wait for another resource load.
pub fn register(
    owner: &'static str,
    handler: Arc<dyn Fn(&mut [(String, mod_api::serde_json::Value)]) + Send + Sync>,
) -> Result<(), String> {
    if owner.is_empty() || owner.trim() != owner {
        return Err("invalid recipe source owner".into());
    }
    let mut handlers = HANDLERS.lock().unwrap_or_else(|e| e.into_inner());
    if handlers.iter().any(|(id, _)| *id == owner) {
        return Err(format!("duplicate recipe source owner: {owner}"));
    }
    handlers.push((owner, handler));
    Ok(())
}

/// Enter before taking the server cache lock. No registration lock survives
/// the snapshot, including during user callbacks and unwinding.
#[doc(hidden)]
pub fn __with_handlers<T>(
    load: impl FnOnce(&[Handler]) -> io::Result<T>,
) -> Option<io::Result<T>> {
    let snapshot: Vec<_> = HANDLERS.lock().unwrap_or_else(|e| e.into_inner())
        .iter().map(|(_, handler)| handler.clone()).collect();
    if snapshot.is_empty() {
        return None;
    }
    if LOADING.replace(true) {
        return Some(Err(io::Error::other("recursive recipe source load")));
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LOADING.set(false);
        }
    }
    let _reset = Reset;
    Some(load(&snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_order_duplicate_reentry_and_release() {
        let register: fn(&'static str, Handler) -> Result<(), String> = register;
        assert!(__with_handlers::<()>(|_| unreachable!()).is_none());
        assert!(register("", Arc::new(|_| unreachable!())).is_err());
        register("first", Arc::new(|rows| {
            assert!(HANDLERS.try_lock().is_ok());
            assert!(__with_handlers::<()>(|_| unreachable!()).unwrap().is_err());
            rows[0].0.push('1');
        })).unwrap();
        assert!(register("first", Arc::new(|_| unreachable!())).is_err());
        register("second", Arc::new(|rows| rows[0].0.push('2'))).unwrap();
        for _ in 0..2 {
            let mut rows = [(String::new(), mod_api::serde_json::Value::Null)];
            let result = __with_handlers::<()>(|handlers| {
                for handler in handlers { handler(&mut rows); }
                Err(io::Error::other("failed resolution"))
            });
            assert!(result.unwrap().is_err());
            assert_eq!(rows[0].0, "12");
        }
        HANDLERS.lock().unwrap().clear();
    }
}
