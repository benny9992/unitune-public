These files are wholly synthetic test inputs. The strict package reuses the
tracked `tests/support/synthetic_package.rs` unit/table definitions and adds
synthetic transport metadata, eight scalar addresses and an A2L byte-order
record. It contains no vendor binary or private calibration. The tune has
explicit synthetic identity and tiny native table capacities. Production
readers and package/definition hash checks are used unchanged in tests.
