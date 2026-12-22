- Ruby: a file loaded before Supercov started (a gem's `version.rb`, which
  Bundler's gemspec requires ahead of everything else) no longer makes the
  runtime read Ruby's Coverage after every test. Coverage never reports such
  a file, so the reads found nothing for it; Shopify's liquid on Ruby 3.3 ran
  its tests in 1.34 s and now in 1.22 s, with every result the same. Each
  decision's records are also worked out once per combination of condition
  values, not once per test.
