# ACPI tables, dumped by Muninn on 2026-12-19

The twenty tables this laptop's firmware hands the kernel, written out
by `acpi dump` at the `muninn>` prompt. One DSDT and nineteen SSDTs,
227,931 bytes of bytecode between them.

They are here because `tools/amlcheck` has no other reference case. An
earlier dump of the same tables was wiped from the stick while it was
being used for something else, and the interpreter work that followed -
`Value::Ref`, `Place`, splitting `DerefOf` from `RefOf` - went in
without ever being run against real firmware. These close that.

What `amlcheck` makes of them, as of the commit that added them:

```
tables       20 loaded, 227931 bytes of bytecode
names        3674
             172 devices, 1214 methods, 976 fields, 1196 values, 14 containers
             64 of those fields are reached through a window
regions      42 memory, 21 port, 0 embedded controller, 0 other
largest      \_SB_.ATKD.WMNB, 5060 bytes of body
skipped      9 statements, 18 conditional blocks
unresolved   0 fields without a region, 28 regions with a computed address
unread       nothing - every term list ran to its end
unhandled    none
```

`SSDT20` through `SSDT39` on the stick are the same tables a second
time - the firmware lists several of them twice and the dump does not
deduplicate. Only the first copies are kept here.

The machine is an ASUS laptop with a GA106 (RTX 3060 Laptop). The
tables describe its own hardware and nothing about whoever owns it.
