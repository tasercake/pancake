# Pancake engineering archive

Browse the [complete archive at ff45cc8](https://github.com/bureauofmissingtools/pancake/tree/ff45cc8920ce311d0b2e1dd74416ada9b6d1b9c9/pancake/docs/archive)
for the implementation plan, qualification reports, and raw test results.
For current build and test commands, see the [developer guide](../../DEVELOPING.md).

## Records used by the current workspace

- The [dependency policy](../../dependency-policy.json) cites the
  [runtime evidence](p0-runtime-evidence.json) and
  [upstream patch review](p0-upstream-patch-review.md). The three
  `p0-runtime-*.patch` files reconstruct the lockfiles used in the review.
- The [vendor guide](../../vendor/README.md) cites the
  [ThreadSanitizer audit](p9-tsan-audit/3dc9bcf/README.md) for the `oneshot` patch.
  Its receipt and raw results are in the same directory.
- The [mutation shard tests](../../scripts/test_verify_mutation_shards.py) use the
  [P0](p0-close-evidence/closure-mutation-outcomes.json.gz) and
  [P1](p1-assurance-evidence/cli-config/mutation-outcomes.json.gz) outcomes as fixtures.

## Reading historical records

From the repository root, read a file from Git history without changing the checkout.

```sh
git show ff45cc8920ce311d0b2e1dd74416ada9b6d1b9c9:pancake/docs/archive/implementation-plan.md
```

Some recorded paths predate the move to `docs/archive/`. See the
[earlier directory layout](https://github.com/bureauofmissingtools/pancake/tree/3163427396c8deadca123e72cb581c2ceb69044d/pancake/docs)
for those paths.
