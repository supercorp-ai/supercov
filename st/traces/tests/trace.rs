#[test]
fn trace() {
    println!("DEBUG={} OPT={}", traces::DEBUG, traces::OPT);
    println!("{}", traces::outer());
}
