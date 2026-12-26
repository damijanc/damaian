# Review checklist

- **Correctness.** Empty input, one element, the largest value, a repeated call.
- **Errors.** Is each failure handled or passed on? Does a partial failure leave
  files, locks or records behind?
- **Callers.** Does every caller still hold what the changed code now expects?
- **Data.** Can old stored data still be read? Is anything overwritten that
  cannot be recovered?
- **Concurrency.** Two runs at once; a check followed by a use.
- **Tests.** Would a test fail if the new behaviour were removed?
- **Documentation.** Does any text still describe the old behaviour?
