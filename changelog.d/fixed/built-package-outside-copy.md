- A package whose tests load it by its own name through a link in
  `node_modules` (`npm link`, a workspace) reached the checkout's own `dist/`,
  outside the measured copy: the tests passed and its source read as never
  run. Such a load is now the copy's, so a build made in the measured command
  credits the source by `import` and by `require`. When the copy has no such
  file, the run says which file the tests loaded from outside the copy and
  which sources its source map names, and every query of those sources says
  they were loaded from `dist/` outside the measured copy.
- A package that imports itself by its own name, with `exports` leading into
  a `dist/` the copy lacks, is named among the files the tests could not
  load, and those warnings now give the project's own build ahead of the
  measured command (`supercov -- sh -c "mkdir -p dist && npm run build && node --test"`).
