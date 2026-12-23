# The debugger refuses rather than guesses

A probe can return a plausible but wrong value, and checking that the whole measure still matches does not catch it: in our experiments that check passed in every case where a part was wrong. So the debugger decides from the query and measure, before sending anything, whether a probe is faithful. If it can't tell, it refuses and gives the reason.

Originally this excluded whole queries outside a small set of templates. [ADR 0009](0009-probe-the-projection.md) narrows that rule to the selected path. The current rules are in the [roadmap](../roadmap.md#what-the-debugger-refuses).
