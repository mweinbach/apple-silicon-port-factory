# Check saved fragment attachments

Use `fragment_samples.py` on a version 1 fragment replay that saved
the preimage, original and candidate outputs as content-addressed
`.samples` files. It needs only the Python standard library and
reads the pixel payloads in pairs of 64 KiB chunks.

```sh
python3 tools/shader-promotion/fragment_samples.py \
    "$REPLAY_LOG" "$REPLAY_RECEIPT" --sha256 "$RECEIPT_SHA256"
```

Pass the log directory containing `replay.json` and the completed run's
statistics file. Use the receipt digest recorded when the run was sealed.
A digest calculated later on the same machine can check a local snapshot.
That alone cannot establish who produced the receipt.

The reader checks draw identity, recipe, device consistency, original
arguments, saved slots, render order and the signed control at both ends.
Each requested draw must have at least one changed color word. A survey
draw has no saved comparison and contributes nothing to the total.

A sample file contains exactly one 32-bit word per pixel. For the default
five colors and depth, leave `--slots` at six. For a different attachment
set, specify the number of color slots plus the final depth slot. Use only
with captures whose attachment representation is one word per pixel.

A repeated content key identifies one file, even when many renders
reference it. The reader rehashes the saved bytes, recounts changed
words against the preimage and checks both sets of recorded counters.
It also recounts any differences between a distinct output and the
original before failing. A zero sign, NaN payload or single channel bit
counts just like any other difference. Only pixel words participate in
this comparison.

A successful report links the readbacks to the supplied receipt.
It cannot verify a signature, certify which indirect grid ran, establish
agreement with another compiler or qualify a timing result. Keep the
original logs, pipeline hashes, route records and timing controls.
