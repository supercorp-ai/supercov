- On Windows, launching a test in a Unix guest keeps the guest's absolute
  paths and file URLs. A host drive letter could prevent Node.js from
  loading the coverage runtime inside the guest.
