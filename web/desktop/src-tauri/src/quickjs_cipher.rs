use rquickjs::{Context, Runtime};

/// Evaluate a YouTube player.js signature or `n`-parameter transform snippet inside
/// a sandboxed QuickJS runtime (`rquickjs`).
pub fn eval_js_transform(script: &str, fn_name: &str, input: &str) -> Result<String, String> {
    let rt = Runtime::new().map_err(|e| format!("QuickJS runtime init failed: {e}"))?;
    let ctx = Context::full(&rt).map_err(|e| format!("QuickJS context failed: {e}"))?;

    ctx.with(|ctx| {
        let escaped_input = serde_json::to_string(input).unwrap_or_else(|_| "\"\"".to_string());
        let escaped_fn = serde_json::to_string(fn_name).unwrap_or_else(|_| "\"\"".to_string());
        let wrapper = format!(
            "{script}\n;(function() {{ var f = globalThis[{escaped_fn}] || eval({escaped_fn}); return String(f({escaped_input})); }})()"
        );
        ctx.eval::<String, _>(wrapper)
            .map_err(|e| format!("QuickJS eval error: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quickjs_deciphers_simple_transform() {
        let script = "function sigDecipher(s) { return s.split('').reverse().join(''); }";
        let out = eval_js_transform(script, "sigDecipher", "abcd1234").unwrap();
        assert_eq!(out, "4321dcba");
    }
}
