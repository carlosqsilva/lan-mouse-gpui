# General Software Architecture

## Events

Each instance of lan-mouse can emit and receive events, where
an event is either a mouse or keyboard event for now.

The general Architecture is shown in the following flow chart:
```mermaid
graph TD
    A[libei Backend] -->|libei Event| D{Input}
    B[macOS Backend] -->|macOS Event| D{Input}
    D -->|Abstract Event| E[Emitter]
    E -->|Udp Event| F[Receiver]
    F -->|Abstract Event| G{Dispatcher}
    G -->|libei Event| H[libei Backend]
    G -->|macOS Event| I[macOS Backend]
```

### Input
The input component is responsible for translating inputs from a given backend
to a standardized format and passing them to the event emitter.

### Emitter
The event emitter serializes events and sends them over the network
to the correct client.

### Receiver
The receiver receives events over the network and deserializes them into
the standardized event format.

### Dispatcher
The dispatcher component takes events from the event receiver and passes them
to the correct backend corresponding to the type of client.


## Requests

// TODO this currently works differently

Aside from events, requests can be sent via a simple protocol.
For this, a simple tcp server is listening on the same port as the udp
event receiver and accepts requests for connecting to a device or to
request the keymap of a device.

```mermaid
sequenceDiagram
    Alice->>+Bob: Request Connection (secret)
    Bob-->>-Alice: Ack (Keyboard Layout)
```

## Problems
The general Idea is to have a bidirectional connection by default, meaning
any connected device can not only receive events but also send events back.

This way when connecting e.g. a PC to a Laptop, either device can be used
to control the other.

It needs to be ensured, that whenever a device is controlled the controlled
device does not transmit the events back to the original sender.
Otherwise events are multiplied and either one of the instances crashes.

To keep the implementation of input backends simple this needs to be handled
on the server level.

## Crossing the edge of the screen
`Enter` only tells the side of the entered device. The place along that side is sent
separately, as a fraction from 0 (top / left) to 1 (bottom / right), so it doesn't
depend on the resolution of either device.

| Message                     | Sent by           | When                                       |
|-----------------------------|-------------------|--------------------------------------------|
| `EnterAt(side, fraction)`   | controlling device| before each `Enter`                        |
| `LeaveAt(fraction)`         | controlled device | before `Leave`                             |
| `Display(index, count, ..)` | controlled device | after `Hello` and `Enter`, one per display |

A side consists of the displays that touch the outermost coordinate in that direction.
The conversion between coordinates and fractions is in `input-event/src/geometry.rs`.

A client can occupy a range of a side instead of all of it. The controlling device
converts between its side and that range, so the messages always refer to the entire side
of the controlled device, and that one doesn't need to know the range.

A range can extend past the ends of the side, if the client is larger. It then can't be entered
in the parts that stick out, and leaving it there returns to the closest end of the side.
The arrangement in the window (`lan-mouse-gpui/src/arrangement`) only changes the side and
the range of a client, there is no other saved position.

The portal on KDE only accepts barriers along entire edges, so the capture is released again if the edge is crossed where no client is.
KDE asks for permission for every new capture session, unless the user allows to restore it. The token for that is saved in
`~/.cache/lan-mouse/input-capture.token` and replaced with each session. Older portals always ask, so the session is kept when clients change. Moving a client along
its side doesn't change the barriers at all.

If two devices are configured to control each other, returning to the controlling device
also starts a capture for it on the controlled one. In this case `EnterAt` is left out,
as the ranges on both devices can differ and `LeaveAt` already placed the cursor.
Other clients on that side are not entered while the device is being controlled from there.

Unknown messages are skipped. If one of the devices runs a version without these
messages, or doesn't know its display geometry, the cursor continues from where it was
last on the entered device and returns to where it had left.

## Keeping the arrangement in sync
The arrangement of the controlling device decides where the cursor crosses. If devices
can control each other, their arrangements should match, so a change on one of them is sent
to all others. The changed device calculates the arrangement from the view of each other
device (`src/layout.rs`), so that they get it completely and all at once. Applying the
changes one by one could move a device to where another one still is.

| Message                               | Sent by         | When                                      |
|---------------------------------------|-----------------|-------------------------------------------|
| `Layout(id, index, count, ..)`        | changed device  | after a change, repeated until answered   |
| `LayoutAck(time, result)`             | receiver        | as response to a complete layout          |
| `Placement(side, start, end, time)`   | changed device  | if there is no answer to the layout       |
| `PlacementAck(time, result)`          | receiver        | as response to `Placement`                |

A layout doesn't fit in one message. Its parts are put together by the receiver, those with
the same `id` belong together. It contains the time of the change, the place of the sender and
the places of the other active clients of the sender. As their addresses can differ, these are
identified by the first 16 bytes of their fingerprints (`lan-mouse-proto/src/layout.rs`).

All places are from the view of the receiver. A place consists of
- the side and the range, where the cursor crosses. If a client occupies `[a, b]` of a side, the
  device occupies `[-a / (b - a), (1 - a) / (b - a)]` of the opposite side of that client. This
  doesn't depend on the size of the displays.
- the bounds, where the device really is. The receiver is the square from (0, 0) to (1, 1).

Both differ if two devices don't touch each other, e.g. those at the left and the right of a
third one. The cursor still has to cross somewhere, so they get the closest free place on each
other. The bounds are saved, as this place can't be used to calculate the view of others. The
window shows devices at their bounds, so that they don't cover each other.

- The latest change is used. Its time is saved as `placed_at` for the moved client and as
  `arranged_at` for all of them. It is always later than all times known to the device, so the
  clocks only matter if several devices were changed without a connection.
- A device that receives an outdated layout sends back its own.
- Nothing is sent before the first change, i.e. clients that were never moved are not affected.
- Both messages are only accepted on incoming connections, as these check the fingerprint of the
  sender. The sender has to be a client of the receiver, which is found by its IP address.
- Clients of the receiver that the sender doesn't have stay where they are. If one of them is in
  the way, the receiver keeps its entire arrangement and tells the sender with the result `Kept`.
  No client is deactivated.
- While the receiver controls a moved device, the window shows the change immediately, but the
  client is only captured at another side after leaving it, as changing that would release the cursor.
- A change opens a connection to all active clients. If that fails, it is sent once there is a
  connection, at the latest when the client connects to this device.
- Versions without these messages skip them. A layout is sent at most four times per connection,
  and only to clients that sent `Hello`, as v0.11.0 disconnects on unknown messages. After that,
  `Placement` is sent at most five times. It only contains the place of the changed device.

## Sharing the clipboard
The controlling device decides whether the clipboard is shared, with the setting `clipboard` of
the client. It applies to both directions, the controlled device only responds. That gives the
controlling device little it couldn't do before, as it can already type and paste there
(`src/clipboard.rs`).

| Message                                      | Sent by            | When                      |
|----------------------------------------------|--------------------|---------------------------|
| `ClipboardRequest(id, Remember)`             | controlling device | after entering a client   |
| `ClipboardRequest(id, Send)`                 | controlling device | after leaving it          |
| `ClipboardRequestAck(id)`                    | controlled device  | as response to a request  |
| `ClipboardPart(id, kind, size, index, data)` | both               | if there is something new |
| `ClipboardAck(id, index, base, received)`    | both               | as response to each part  |

- After entering a client, the contents are sent if they changed since the last time.
- After leaving it, only what was copied there in the meantime is sent back. For this, the client
  remembers what it had when it was entered. Otherwise, its old contents would replace e.g. a
  copied folder or a password on the controlling device, which are not sent.
- The clipboard is not accessed on any device unless the setting is enabled.
- The contents are only read again if something was copied since. macOS counts the changes, on
  Wayland they are watched in the background.
- Text and images are sent, up to 16 MiB, and files up to 100 MiB. If there are several, files are
  preferred to text, and text to images. Images are sent as PNG. macOS converts TIFF, which is the
  only format of some apps.
- The clipboard only contains the paths of files, so their names and contents are sent
  (`src/clipboard/files.rs`). Nothing is sent if one of them is a folder. The receiver stores them in
  a folder in the cache of the user and copies those paths. It keeps the last two sets of files, as
  the older one could still be pasted while the next one arrives.
- Contents are split into parts of 1 KiB, as larger packets could be fragmented
  (`lan-mouse-proto/src/clipboard.rs`). At most 64 parts are sent without a response, so that
  input events, which use the same connection, are not delayed.
- `ClipboardAck` has the `index` of the part it responds to. All parts before `base` have arrived,
  and `received` has a bit for each one from there on. A part is repeated if three that were sent
  later have arrived.
- The `id` is increased for each contents and each request on a connection. Delayed parts of older
  contents are ignored.
- Without any progress, messages are repeated every 250 ms. This is given up after a few times, as
  the other device may run a version without them. They are only sent to clients that sent `Hello`,
  as v0.11.0 disconnects on unknown messages.
- Contents marked as secret by a password manager are not sent, and contents are never logged.

## Device State - Active and Inactive
To solve this problem, each device can be in exactly two states:

Either events are sent or received.

This ensures that
- a) Events can never result in a feedback loop.
- b) As soon as a virtual input enters another client, lan-mouse will stop receiving events,
which ensures clients can only be controlled directly and not indirectly through other clients.

