- Listing a Ruby project's mutants no longer stops with a panic when a method's
  whole body is a `!=` comparison, as in `self[key] != nil`. Shopify's liquid
  has one, so its mutants could not be listed at all.
