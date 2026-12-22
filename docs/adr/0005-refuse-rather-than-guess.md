# The debugger refuses rather than guesses

A probe can return a plausible but wrong value, and checking that the whole measure still matches does not catch it: in our experiments that check passed in every case where a part was wrong. So the debugger decides from the query and measure, before sending anything, whether a probe is faithful. If it can't tell, it refuses and gives the reason.

The rules refuse anything unrecognised. This costs coverage, since some correct probes are refused, and we accept that because an agent acts on a wrong value but can work around a refusal. The current rules are in the [roadmap](../roadmap.md#what-the-debugger-refuses).
