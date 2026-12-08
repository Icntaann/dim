## Summary

<!-- What changes and why. Link the primary issue (`Fixes #N` / `Refs #N`) and existing design material for affected public promises; explain any changes to them. -->

<!-- For non-trivial changes (skip for trivial fixes):
- **Blocks & invariants**: list changed responsibility blocks and the key invariant each owns; note any deleted tests and their replacements.
- **Design / structure deltas**: state any contract gap filled, invariant changed, or boundary intentionally left unchanged.
-->

## Design rule checklist

Answer each item; write "n/a" with a reason where it does not apply. Rules: [architecture rules](../docs/rules/architecture.md), [plugin model decisions](../docs/decisions/plugin-model-and-routing.md).

- [ ] Scope: each new part is placed by the owner of its state and lifecycle (process / Session / branch); no wiring module.
- [ ] Commands and results: changes to another module's state are command events; the owner writes the result; a command with no effect writes no event and the caller's reply says so.
- [ ] Handover: every handover point is an explicit event; nothing is revoked after handover.
- [ ] Timeline `before` callbacks only transform the draft synchronously: they never block the write or wait for external work (ask the event owner for a generic field when the draft cannot express it). Entries validate only shape and authorization; feature checks belong to the feature owner.
- [ ] Infrastructure (Timeline, Dispatcher, event envelope, assembly and lifecycle, Session and branch facades) is unchanged, or the change comes from and closes within the infrastructure itself.
- [ ] Core mechanisms and consumers gain no plugin-specific handling.
- [ ] Batch: facts that take effect together are written in one batch, with the deciding event last.
- [ ] Context: only handed-over, consumed facts reach the model context.
- [ ] No reading another plugin's internal state or deciding for it.
- [ ] Cross-language faces: new public services use data faces, existing dependencies state their current face, and a leaf injects and provides only data faces ([architecture rules](../docs/rules/architecture.md#5-cross-language-pure-data-faces)).
- [ ] Business configuration stays out of loader rows; contracts are language-neutral.
- [ ] Missing mechanism capabilities are raised as requirements (problem, why existing mechanisms fail, generic capability, ordering impact, owner/issue).
- [ ] Timeline holds only facts later decisions use; UI-only changes go through Session broadcast notices; process-level state is changed through its owner's typed write operation, not the Timeline.

## Documentation

- [ ] Any change to an accepted decision is recorded with owner confirmation in [docs/decisions/README.md](../docs/decisions/README.md) ([Decision 028](../docs/decisions/documentation-and-governance.md)).
- [ ] No other module's design is changed; a cross-module requirement is stated for its owner.
- [ ] Delivery status is not added to an ADR, index or roadmap; binding details are in a binding appendix.

## Verification

<!-- Tests and checks run. -->
