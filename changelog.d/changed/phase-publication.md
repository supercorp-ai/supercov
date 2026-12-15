- Coverage uses less memory on tests with many assertions. Node stores
  consecutive events from the same assertion together. JavaScript and
  Rust runs publish the index without copying every assertion's hit list.
