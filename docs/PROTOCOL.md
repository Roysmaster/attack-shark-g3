# Protocol

The G3's receiver (`1d57:fa60`) is shared by several Attack Shark mice (X3, X6,
R1, X11, ...). The G3 uses the "X3/M600" dialect:

- **Transport.** Feature reports on interface 2. A read is armed by sending
  `a0 RR LL 00 PP 00 00 00`, then waiting until feature report `0xa0` returns
  `a0 01`, then reading report `RR`.
- **Reports.**

  | Report | Contents |
  |---|---|
  | `0x04` | DPI and sensor |
  | `0x05` | Lighting, sleep and debounce |
  | `0x06` | Polling rate |
  | `0x08` | Button table |
  | `0x09` | Macro pages |
  | `0x0c` | Profile metadata |
  | `0x0b` | Version |
  | `0x03` | Input events: battery, DPI stage, profile, write acknowledgements |
- **Checksums.** Reports 0x04, 0x05 and 0x08 end with a big-endian 16-bit sum of
  their payload. Report 0x06 and the profile report use complement bytes.

[`src/protocol.rs`](../src/protocol.rs) has the full byte layouts, and its unit tests use packets
captured from real hardware.

## Battery report

The mouse sends input report `0x03` about every two seconds while it is awake:

```
03 MM 40 SS LL
```

| Byte | Meaning |
|---|---|
| `MM` | Model: `0e` G3, `55` X11 family, `10` X3 family |
| `SS` | `01` on battery, `02` full, `03` charging |
| `LL` | Level in percent; in tenths (0–10) when `MM` is `10` |

Both `g3ctl` and the kernel module decode this report.
