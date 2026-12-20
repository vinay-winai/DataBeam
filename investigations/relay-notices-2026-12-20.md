# Relay joined notices, turn-off button, and rendezvous findings — 2026-12-20

Changes made after the 2026-12-19 audit annotations. All uncommitted in the
working tree at time of writing; nothing pushed, tagged, or released
(standing instruction).

## 1. Post-join relay notices (custom + public)

Both platforms already emitted an engine marker (`DATABEAM_RELAY_JOINED_V1`)
once croc joined the external relay room. That marker now also carries the
endpoint the attempt is actually using:

- Desktop: `TransferMsg::CrocRelayJoined(String)` at
  `src/backend.rs:1274`. The endpoint is resolved per attempt at
  `src/backend.rs:3990` — custom override, else rotation candidate, else the
  code-derived public relay (`croc_relay_for_code`; skipped for ESM).
  Emission at `src/backend.rs:4095`.
- Android: `publicRelay`/`publicRelayJoined` state alongside the existing
  custom fields, set at attempt start
  (`TransferService.kt:1097`) and flipped by the same marker
  (`TransferService.kt:1583`).

Display (only after the room is actually joined, never at click time):

- Custom relay: “Sending/Waiting via custom relay \<endpoint\> — make sure
  the peer selected the same custom relay (and password).”
- Public relay: plain “Sending/Waiting via public relay \<endpoint\>” — no
  peer-setup hint, since both sides derive the relay from the code.

Locations: desktop handler `src/main.rs:4577`, notice label under the status
header while Preparing/WaitingForReceiver at `src/main.rs:10237` (also
appended once to the transfer log); Android appended in
`TransferLabels.kt:107` (sender) and `TransferLabels.kt:118` (receiver),
rendered as the first line of the transfer-card detail.

Croc **text** transfers behave identically: same croc process, same relay
argument (`src/backend.rs:4658`, then the `--text` branch at
`src/backend.rs:4673`), same marker. Route-preference flags are still not
applied to text, so LAN discovery can bypass the relay — and then no joined
notice appears, correctly.

## 2. “Turn off custom relay” button (Send/Receive, Croc only)

Visible only under the existing “Custom relay active” badge condition —
Croc mode with a custom relay selected (desktop send also hides it for
browser send). No badge/button in Sendme or EasySendMe modes, and no public
badge exists.

- Desktop: buttons at `src/main.rs:9240` (send) and `src/main.rs:9890`
  (receive), calling `turn_off_custom_croc_relay()` at `src/main.rs:7346`.
  Clears the saved-relay selection and the legacy free-text relay, syncs the
  cache, clears the joined notice, marks settings dirty (debounced persist).
  The saved entry stays in the Settings list for re-selecting.
- Android: buttons at `MainActivity.kt:665` / `MainActivity.kt:710`
  (visibility synced with the badges at `MainActivity.kt:1840`), calling
  `AppSettings.selectCustomRelay(null)` via `turnOffCustomRelay()` at
  `MainActivity.kt:1778`. Settings list re-rendered afterwards.

Semantics: affects the **next** transfer only (a running transfer keeps the
endpoint it started with) and is disabled/greyed while a transfer is running.

Rationale: a custom relay is a deliberate privacy/routing pin, so there is
no silent fallback to public relays on failure or peer mismatch — the peer
must select the same custom relay (and password). The button is the explicit
escape hatch.

## 3. Rendezvous findings (engine-verified)

- **Relay rendezvous is same-relay/same-room:** both peers connect to the
  same relay control endpoint and join the room derived from the code
  (`RoomName` from `codephrase.Parse`), handshake via
  `HandshakeTCPServerCapability`. The control connection carries the
  handshake/PAKE; its banner lists that relay’s data ports (same host,
  different ports) used for relay-mode payload.
- **Control vs data port still distinct:** rendezvous requires the control
  port; a data port on the same host is a separate room namespace.
- **LAN = sender-local relay, no external relay:** the sender runs an
  ephemeral local relay (listeners on its own machine), broadcasts
  `croc<port>`, joins its own room via loopback, and the receiver’s discovery
  race joins that room via the sender’s LAN address. The joined marker is
  suppressed for `usingLocal`, so no external-relay notice appears.
- **Receiver-first timing:** the receiver’s LAN discovery window is only
  200 ms (`receivePeerDiscoveryTimeLimit`), external attempt staggered by
  75 ms. If the sender starts later, the receiver first joins the external
  relay room, then the local-probe PAKE over that connection yields the
  sender’s LAN endpoints and the receiver switches to the sender’s local
  relay. Caveat: if the external relay is down and the sender starts after
  the 200 ms window, the receiver fails rather than discovering it later.

## 4. Compile/test fixes during verification

- Desktop field collision (`croc_relay_notice` pre-existing field vs the
  renamed custom-relay notice): custom field restored to
  `croc_custom_relay_notice`; pre-existing field and its uses untouched.
- Test-module import for `SavedCustomCrocRelay` added.
- Android: `renderCustomRelaysList` was an onCreate-local `lateinit var`
  invisible to the class-level turn-off helper — promoted to a class
  property; all existing call sites unchanged.
- Android test expectation: public receiver message ends with a period.

Verified: desktop targeted tests 2/2 (joined notice by direction incl.
public case; turn-off clears selection + legacy relay); Android
`TransferLabelsTest` 14/14 (incl. `publicRelayHintAppearsOnlyAfterRoomJoined`),
`RelayRecoveryTest` 32/32.
