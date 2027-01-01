pub fn strip_model_context_marker(model: &str) -> (&str, Option<&'static str>) {
    let mut name = model.trim();
    let mut marker = None;
    // Clients that add their own marker to a "[1m]" model ID send it twice.
    while let Some((base, suffix)) = name
        .len()
        .checked_sub(4)
        .and_then(|at| name.split_at_checked(at))
        && suffix.eq_ignore_ascii_case("[1m]")
    {
        name = base;
        marker = Some("1m");
    }
    (if marker.is_some() { name } else { model }, marker)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_only_final_context_marker() {
        assert_eq!(
            strip_model_context_marker(" claude[1M] "),
            ("claude", Some("1m"))
        );
        assert_eq!(strip_model_context_marker(" claude "), (" claude ", None));
        assert_eq!(strip_model_context_marker("é"), ("é", None));
        assert_eq!(
            strip_model_context_marker("gpt[1m][1m]"),
            ("gpt", Some("1m"))
        );
    }
}
