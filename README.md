# Stellwerk

Stellwerk is a policy-gated runtime for agent tasks: every workspace change passes through an authorized, recorded, offline-verifiable decision.

## Build and run

```sh
cargo build --release
cargo run -p stellwerk-cli -- --demo
cargo run -p stellwerk-cli -- verify --store <store.db> <task-id> --strict
```

`just check` is the strict validation gate.

## License

Licensed under the [Apache License, Version 2.0](LICENSE-APACHE).
