## Summary

## Tested

Run the [checks relevant to this change](../CONTRIBUTING.md#test-what-your-change-touches).

- [ ] The checks relevant to this change passed
- [ ] Changed or new behaviour is covered by a Lanes scenario, or the reason it cannot be is stated below
- [ ] Where the table calls for AMD and NVIDIA, they passed on both. Otherwise, say which vendor still needs to run them:

GPU, driver and backend:

The `Evidence:` line `tuxbox.py check` prints last, one per card (it names the commit it tested; run it on this pull request's head):

```text
```

Commands run and their results:

```text
```

## Checks

CI runs the [code checks](../CONTRIBUTING.md#code-checks): the Python and Rust unit tests, the translator tests through DXC, a Windows typecheck, clippy, formatting, rustdoc, and Miri on the providers. It has no GPU.

If this pull request changes evidence JSON, regenerate the results table and the progress map and include both files:

```sh
python tuxbox.py status > docs/RESULTS.md
python tuxbox.py status --svg docs/progress.svg
```
