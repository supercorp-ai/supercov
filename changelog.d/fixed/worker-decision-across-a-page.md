- A Rust Worker under `wrangler dev` no longer loses a decision now and then.
  A decision's record can cross a page of the coverage region, and the poller
  reads only the pages marked as written; the record marked only its first
  page, so a take read it as empty unless another probe had written the next
  page. A branch body was then covered while its condition's outcome showed
  as never observed, and the 100% gate could fail on unchanged code. A
  record now marks every page it is on.
