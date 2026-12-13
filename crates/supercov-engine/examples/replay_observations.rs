use supercov_engine::coverage_report::RawTestResult;

fn main() {
    let mut records = 0;
    let mut events = 0;
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        let [before, after]: [RawTestResult; 2] = serde_json::from_str(&line).unwrap();
        assert!(before == after, "record {records} differs");
        records += 1;
        events += before.runtime.iter().map(|x| x.events.len()).sum::<usize>();
    }
    assert!(events > 0);
    println!("Rust matched {records} records with {events} ordered events");
}
