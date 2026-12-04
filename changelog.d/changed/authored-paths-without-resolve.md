- A Node process starts sooner in a project with many measured files: it
  finds each one's authored or changed text with one stat and a plain join
  instead of an existence check and two `path.resolve` calls.
