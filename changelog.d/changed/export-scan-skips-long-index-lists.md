- A Node process spends less time on each CommonJS module it loads: the
  search for container and VM builders no longer lists every index of an
  exported Buffer, typed array or long array to read its first 200 keys.
