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
The arrangement of the controlling device decides where the cursor crosses. If two devices
can control each other, both arrangements should match, so a change is also sent to the
device that was moved.

| Message                               | Sent by         | When                                      |
|---------------------------------------|-----------------|-------------------------------------------|
| `Placement(side, start, end, time)`   | changed device  | after a change, repeated until answered   |
| `PlacementAck(time, result)`          | receiver        | as response to `Placement`                |

`side` and the range are from the view of the receiver: the side is the opposite one, and if a
client occupies `[a, b]` of a side, the device occupies `[-a / (b - a), (1 - a) / (b - a)]` of
the side of that client. This doesn't depend on the size of the displays.

- The latest change is used. Its time is saved as `placed_at` and is always later than all times
  known to the device, so the clocks only matter if both were changed without a connection.
  Clients that were never moved have no time and are not sent.
- `Placement` is only accepted on incoming connections, as these check the fingerprint of the
  sender. The sender has to be a client of the receiver, which is found by its IP address.
- If another active client is at that place, the receiver keeps its arrangement and tells the
  sender with the result `Kept`. No client is deactivated.
- While the receiver controls the sender, the window shows the change immediately, but the client
  is only captured at another side after leaving it, as changing that would release the cursor.
- A change opens a connection. If that fails, it is sent once there is a connection, at the latest
  when the client connects to this device.
- Versions without these messages skip them. `Placement` is sent at most five times per connection.

## Device State - Active and Inactive
To solve this problem, each device can be in exactly two states:

Either events are sent or received.

This ensures that
- a) Events can never result in a feedback loop.
- b) As soon as a virtual input enters another client, lan-mouse will stop receiving events,
which ensures clients can only be controlled directly and not indirectly through other clients.

