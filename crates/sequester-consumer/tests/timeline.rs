//! Scripted host observations under one monotonic clock.
use sequester::timeline::{Children, Lifetime};
use std::time::Duration;

#[test]
fn parent_exit_does_not_release_a_live_or_unobserved_child() {
    let ms = Duration::from_millis;
    let run = |children, empty, sampled_through| Lifetime::Started {
        parent_exit: Some(ms(5)),
        children,
        empty,
        sampled_through,
    };
    let late = Children::LastExit(ms(9));
    assert_eq!(run(Children::Unknown, Some(ms(5)), None).release_at(), None);
    assert_eq!(run(late, Some(ms(5)), None).release_at(), None);
    assert_eq!(run(late, None, Some(ms(10))).release_at(), None);
    let joined = run(late, Some(ms(10)), Some(ms(8)));
    assert_eq!(joined.release_at(), Some(ms(10)));
    assert_eq!(joined.final_sample_covered(), Some(false));
    let normal = run(Children::LastExit(ms(4)), Some(ms(6)), Some(ms(5)));
    assert_eq!(normal.release_at(), Some(ms(6)));
    assert_eq!(normal.final_sample_covered(), Some(true));
    let missing = run(Children::None, Some(ms(5)), None);
    assert_eq!(missing.final_sample_covered(), None);
    let cancelled = Lifetime::NotStarted(ms(1));
    assert_eq!(cancelled.release_at(), Some(ms(1)));
    assert_eq!(cancelled.final_sample_covered(), None);
}
