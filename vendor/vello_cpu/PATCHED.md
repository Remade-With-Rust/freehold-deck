# vello_cpu 0.2.0, patched

This is vello_cpu 0.2.0 from crates.io (Apache-2.0 OR MIT, © the Vello authors), unchanged except
for one fix in `src/dispatch/multi_threaded.rs`, `record_finished_commands`: while flushing
(`abort_empty == false`) it blocks on `recv()` instead of spinning on `try_recv()`.

The spin starves the dispatcher's own worker threads when the process has fewer usable cores than
`num_threads` (affinity, CPU caps, a busy machine): renders take seconds to forever. With the
fix, a one-core DeckCraft PDF export takes 3.3–3.9 s instead of 5.5 s to never, with identical
output. vello_cpu 0.3.0 still spins. Drop this copy once a release fixes it.
