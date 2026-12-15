# Quality Assurance: [Title taken from specs.yaml]

## 1. Verdict & Automated Signals (Harness)

- **QA verdict**: `APPROVED` | `CHANGES_REQUESTED`
- **Existing test suite (Harness)**: `PASS` | `FAIL` ([command run + exit code])
- **Scope of the `git diff`**: [Short list of modified/created files]

## 2. Compliance with Objectives (`specs.yaml`)

- **OBJ-1**: `COMPLIANT` | `NON-COMPLIANT` | `PARTIAL`
  - *Evidence in the diff*: `src/path/file.rs:42` — [Factual finding]
- **OBJ-2**: ...

## 3. Critical Tests & Edge Cases (`tester`)

- **Tests run in the copy of the tester** (not kept: quote those that fail):
  - `tests/test_name.rs` (`cargo test ...` $\rightarrow$ `PASS`): covers [edge
    case from section 4 of `specs.yaml`]
- **Critical coverage gaps**: [None | Precise description if an edge case from
  `specs.yaml` is not tested]

## 4. Detected Anomalies

### Blocking (Trigger the `lead` correction pass)

- **[BUG-1]** `src/path/file.rs:88` — [Factual description of the defect,
  vulnerability, silent failure or violation of `specs.yaml`]
  - *Expected correction*: [Verifiable target result, without dictating the
    implementation]

### Non-blocking (Informational for the user — no `lead` pass)

- **[NOTE-1]** `src/path/file.rs:12` — [Minor remark on style or non-critical
  optimization]
