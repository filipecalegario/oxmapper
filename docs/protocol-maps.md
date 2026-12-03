# libmapper 2.6.1 map protocol: creation, data flow, unmapping

This document specifies, from the C source in `libmapper/src`, how a simple one-to-one map is negotiated between two devices in different processes and how signal data then flows. Scope: source `a.1/out` (float, length 1, output) on device A, destination `b.1/in` (float, length 1, input) on device B, no instances (`num_inst` 1, `use_inst` false), map requested by a third party (graph / webmapper) on the multicast bus. All file:line references are relative to `libmapper/src`.

## 0. Sockets and addressing (needed to read the rest)

Every process (`mpr_net`) owns three "network" servers plus two servers per local device (network.c:52-57, network.c:441-540, network.c:645-760):

| Index | Name in code | Protocol | Port | Used for |
|---|---|---|---|---|
| 0 | `SERVER_BUS` | UDP multicast | 224.0.1.3:7570 (network.c:666-676) | receiving bus traffic |
| 1 | `SERVER_MESH_UDP` | UDP unicast | random (network.c:729-740) | sending ALL admin traffic (bus and unicast) and receiving unicast admin traffic |
| 2 | `SERVER_MESH_TCP` | TCP | same number as mesh UDP (network.c:743-755) | admin over TCP (subscriptions with `@protocol osc.tcp`) |
| per device | `SERVER_DATA_UDP` | UDP | random, advertised as `@port` in `/device` (network.c:472-483, 507) | signal data |
| per device | `SERVER_DATA_TCP` | TCP | same number as the data UDP port (network.c:485-497) | signal data when map `@protocol` is `osc.tcp` |

Admin messages are always sent as an OSC bundle from the mesh UDP socket: `mpr_net_send()` uses `lo_send_bundle_from(net->addr.bus, net->servers[SERVER_MESH_UDP], ...)` for the bus and `lo_send_bundle_from(net->addr.mesh, servers[SERVER_MESH_UDP or SERVER_MESH_TCP], ...)` for unicast (network.c:783-818). Consequence: the UDP source port of any admin packet (bus or unicast) is the sender's mesh UDP port, and that is what the peer stores as the "admin address" of a link (network.c:1281, link.c:155). The admin bundle timetag is "now" unless a time is passed (network.c:820-831), receivers ignore it except for `/ping`.

The map handlers `/map`, `/mapTo`, `/mapped`, `/map/modify`, `/ping` (typespec `"hiid"`), `/unmap` are registered with the graph as user data on all three network servers, bus included (network.c:185-195, network.c:413-438). `/<devname>/subscribe` is registered on the same three servers per local device (network.c:197-203, network.c:419-425). Graph handlers (`/device`, `/logout`, `/mapped`, `/signal`, `/signal/removed`, `/sync`, `/unmapped`, `/who`) are registered on all three network servers (network.c:206-217, network.c:626-635, 720, 734, 752). Signal data handlers are registered only on the device data servers, path `/<signame>` (signal.c:720, network.c:597-610, signal.c:734-735).

All network servers and data servers have the liblo queue disabled with `lo_server_enable_queue(server, 0, 1)` (network.c:477, 495, 719, 733, 751), so bundles with future timetags are dispatched immediately.

Signal names in admin messages are "full names" without a leading slash, built as `"%s/%s"` device name / signal name, e.g. `a.1/out` (signal.c:1781-1784 `mpr_sig_get_full_name`). Receivers also tolerate a leading slash (`prefix_cmp`, network.c:1498-1522).

## 1. Message sequence from `/map` to data

### 1.1 Overview (default case, no prior link between A and B)

| # | Sender | Transport and destination | Message |
|---|---|---|---|
| 1 | Graph (webmapper) | bus multicast | `/map "a.1/out" "->" "b.1/in" [@props...]` |
| 2 | B | bus multicast (from B mesh UDP port) | `/a.1/subscribe "device"` |
| 3 | A | unicast to B mesh UDP port (source of msg 2) | `/device "a.1" @port <A data port> ...` |
| 4 | B | unicast to A admin addr | `/ping` (link clock sync), then `/signal "b.1/in" ...` and `/mapTo "b.1/in" "<-" "a.1/out" @id ... @slot ...` in one bundle |
| 5 | A | bus multicast | `/b.1/subscribe "device"` |
| 6 | B | unicast to A mesh UDP port | `/device "b.1" @port <B data port> ...` |
| 7 | A | unicast to B admin addr | `/ping`, then `/signal "a.1/out" ...` and `/mapTo "a.1/out" "->" "b.1/in" @id ... @src@...` |
| 8 | B | unicast to A admin addr | `/signal "b.1/in" ...` and `/mapped "b.1/in" "<-" "a.1/out" @id ... @dst@...` (B is now READY) |
| 9 | A | unicast to B admin addr | `/mapped "a.1/out" "->" "b.1/in" @id ... @expr ... @src@...` (A becomes READY and ACTIVE) |
| 10 | B | unicast to A admin addr | `/mapped ...` (B becomes ACTIVE) |
| 11 | A and B | to their own subscribers (e.g. webmapper) | `/signal` and `/mapped` |
| 12 | A | data socket to B data port | bundle containing `/in ,f <value>` |

Steps 4 to 10 can interleave differently depending on timing; the state machine below is what matters. If a link between A and B already exists and is connected (admin address known), steps 2, 3, 5, 6 are skipped: B sends `/mapTo` immediately from `mpr_net_handle_map` (network.c:1898-1918), and A may become READY directly when handling `/mapTo` and answer `/mapped` at once (network.c:1999-2026).

### 1.2 Step 1: `/map` from the third party

Format produced by a graph for a non-local map: `mpr_map_send_state(m, -1, MSG_MAP, 0)` (map.c:2349). For a non-local map the destination slot direction is `MPR_DIR_OUT` (slot.c:59-60: `is_src(0) == sig_is_local(0)`), so the "forward" form is used (map.c:2381-2386): `"a.1/out" "->" "b.1/in"`. `@id` is only added if the map has a non-zero id (map.c:2394-2398); maps created with `mpr_map_new` in a graph have no id, so webmapper does not send `@id`. Then the properties staged by the user (map.c:2434 `mpr_obj_add_props_to_msg`, object.h:71-72: for a non-local object only the staged table is serialised), e.g. `@expr "y=x*10+1"`, `@process_loc "src"`, `@muted F`. Source and destination slot properties are only added if the signals are local to the sender (slot.c:191-215), so a graph sends none. Sent on the bus (`mpr_obj_push`, object.c:356-371).

Accepted argument grammar (`parse_sig_names`, network.c:1663-1716): the first three arguments must be strings (`"sss"` prefix). Either `src1 ... srcN "->" dst` or `dst "<-" src1 ... srcN`, followed by `@key value...` pairs. Each name must contain a `/` after its first char. With several sources they must be in strictly increasing `strcmp` order (`is_alphabetical`, network.c:113-122). Property key grammar is parsed by `mpr_msg_parse_props` (message.c:86-200): keys start with `@` (or `+@` / `-@` for list add/remove), values are all following non-key args and must have a homogeneous type (T/F/b are interchangeable). Keys `@dst@<prop>`, `@src@<prop>` (slot 0) and `@src.<n>@<prop>` address slot properties (message.c:137-158). Aliases: `expression`, `maximum`, `minimum` (property.c:131-136).

Who reacts: `handler_map` (network.c:1925) calls `find_map(..., MPR_LOC_DST, ADD | UPDATE)` (network.c:1721). Only a process with a registered local device owning the destination signal proceeds (network.c:1789-1810); A rejects it (`RETURN_ARG_UNLESS(is_loc || MPR_LOC_DST != loc, MPR_MAP_ERROR)`, network.c:1809). A destination that is an output signal is rejected (network.c:1805-1808). If an `@id` (`h`) is present it is used to look the map up first (network.c:1735-1795). Otherwise the map is looked up by names and, if missing, created with `mpr_graph_add_map` (network.c:1844-1868, graph.c:736).

Mandatory for B to accept `/map`: the three name strings with `->` (or `<-`), destination being a local input signal of a registered device. Everything else is optional.

### 1.3 What B does on `/map` (map creation on the destination)

`mpr_graph_add_map` (graph.c:736-790):

1. Creates (or finds) the remote signal record `a.1/out` and its remote device record `a.1` (graph.c:715-726, graph.c:610-645). A remote device record gets id `crc32(name) << 32` (graph.c:516, id.h:15-16).
2. Creates a link record between B and A (graph.c:766, graph.c:669-690). `mpr_link_init` (link.c:86-140) generates a link id with `mpr_dev_generate_unique_id` and, because the remote device is not local, sends on the bus the message `/a.1/subscribe` with a single string argument `"device"` (type tag `,s`, no `@lease`, no `@version`) (link.c:127-139). It also initialises `clock.rcvd.time = now + 10 s` (link.c:117-126), which gives the link a grace period before ping timeout.
3. Creates the local map (`mpr_map_init`, map.c:220-264, then `mpr_local_map_init`, map.c:111-185):
   - Source slot: `dir = MPR_DIR_IN` on B (slot.c:59-60), `id = mpr_graph_generate_unique_id(g)` (map.c:241), i.e. B's graph resource counter (graph.c:1166-1169).
   - Destination slot: `dir = MPR_DIR_IN` because the signal is local (map.c:244-245), `id = -1` (slot.c:64).
   - `locality = MPR_LOC_DST` (map.c:136-139).
   - Map id: because B is the destination and the map has no id yet, `id = mpr_dev_generate_unique_id(dst_dev)` (map.c:147-154), see section 2.3.
   - `process_loc = MPR_LOC_SRC` because all sources belong to one device (`one_src`) (map.c:156-163, 181-182).
   - `protocol = MPR_PROTO_UDP` initially (map.c:260) but not marked as set (map.c:211-212).
   - `status = MPR_STATUS_NEW | MPR_STATUS_STAGED` (map.c:259).

Then `handler_map` clears REMOVED/EXPIRED (network.c:1945) and, since the map is not ACTIVE, calls `mpr_net_handle_map` (network.c:1872-1920) which applies the message properties (`mpr_map_set_from_msg`, map.c:2156) and then, for each remote source slot, sends `/mapTo` only if the link already has an admin address; otherwise it logs "delaying map handshake while waiting for network link" and sends nothing (network.c:1905-1912).

Properties from `/map` stored at B (`mpr_local_map_set_from_msg`, map.c:2094-2154): `@process_loc` (`src`/`dst`) is honoured only when `one_src`, and is forced to `dst` if `@expr` contains `y{-` (map.c:2108-2124). While the map is not READY, `@expr` is only stored in the synced table (map.c:2138-2142). `@muted`, `@version`, and unknown extra properties are stored (map.c:2318-2323). `@protocol` and `@use_inst` are stored and mark the property as set (map.c:2265-2315).

### 1.4 Steps 2, 3, 5, 6: the one-shot `/subscribe "device"` and the `/device` reply

On A, `handler_subscribe` (network.c:1404-1467) parses the string args; `"device"` sets `flags = MPR_DEV`; with no `@lease` the timeout stays `-1`. `mpr_dev_manage_subscriber` (device.c:1121-1231) with `timeout_sec = -1` neither adds nor renews a subscription (device.c:1136, 1189), it only "brings the subscriber up to date": `mpr_net_use_mesh(net, addr)` with `addr = lo_message_get_source(msg)` and sends `/device` (device.c:1206-1208), i.e. unicast to B's mesh UDP port (the source port of the bus packet). Note: `@lease 0` would mean unsubscribe (device.c:1141-1152), so do not send a zero lease; send no lease at all.

On B, `handler_dev` (network.c:1222-1345) is a graph handler. Requirements for it to connect the link (network.c:1253-1295): the device record must exist and have a local link without admin address, the packet must have a source host and port, and the message must contain `@port` (int32, the data port). Then `mpr_link_connect(link, host, atoi(admin_port), data_port)` (network.c:1302, link.c:142-171) stores:

- `addr.admin` = sender host + UDP source port of the `/device` packet (the peer's mesh UDP port),
- `addr.data.udp` = host + `@port` over UDP, `addr.data.tcp` = host + `@port` over TCP with TCP_NODELAY (link.c:150-153).

`mpr_link_connect` then calls `mpr_link_housekeeping` (link.c:166-170), which sends a `/ping` if the link has maps (link.c:501-505). Then `handler_dev` walks the maps waiting on this link (network.c:1305-1337): for maps whose locality includes DST (B's case) it sends, to the admin address, `/signal` for the local destination signal and `/mapTo` (`mpr_map_send_state(map, i, MSG_MAP_TO, 0)`); for maps whose locality includes SRC (A's case, step 7) it sends `/signal` for the local source signal(s) and `/mapTo` (`mpr_map_send_state(map, -1, MSG_MAP_TO, 0)`).

Any `/device` from the peer (including a bus broadcast) triggers this, since the source port of bus traffic is also the mesh UDP port (network.c:813-815).

### 1.5 `/mapTo` formats

Built by `mpr_map_send_state` (map.c:2349-2465). The layout is: names, optional `@id`, synced map properties, optional `@slot`, source slot properties, destination slot properties.

From B (destination, `dst_dir == MPR_DIR_IN`), step 4:

```
/mapTo ,sss sh <props> si <dst slot props>
  "b.1/in" "<-" "a.1/out"
  "@id" <int64 map id>
  <map props, see 1.7>
  "@slot" <int32 B's source slot id>
  "@dst@length" <i 1> "@dst@type" <c 'f'> "@dst@direction" <s "input"> "@dst@num_inst" <i 1>
```

- Names: map.c:2365-2386 (`dst "<-" srcs` when `dst_dir == MPR_DIR_IN`).
- `@id`: map.c:2394-2398.
- `@slot`: added when `dst_dir == MPR_DIR_IN` and the command is `MSG_MAP_TO` (or the map is not READY and the command is not `/map`) (map.c:2436-2446). One int32 per source slot, in slot order.
- Source slot props: only for `MSG_MAPPED` or `dst_dir == MPR_DIR_OUT` (map.c:2449-2457), so none here.
- Destination slot props: `mpr_slot_add_props_to_msg(msg, m->dst, -1)` (map.c:2460-2461), which emits `@dst@length` (i), `@dst@type` (c, the OSC char type), `@dst@direction` (s, `"input"`/`"output"`), `@dst@num_inst` (i), only if the signal is local to the sender (slot.c:176-216).

B also puts `/signal "b.1/in" <signal props>` in the same bundle before `/mapTo` (network.c:1331-1333 or 1915-1917). This matters: A gets B's `@min`/`@max` from it, which are needed for the default expression (section 4).

From A (source, `dst_dir == MPR_DIR_OUT`), step 7:

```
/mapTo
  "a.1/out" "->" "b.1/in"
  "@id" <int64 map id>
  <map props>
  "@src@length" <i 1> "@src@type" <c 'f'> "@src@direction" <s "output"> "@src@num_inst" <i 1>
```

Source props are emitted because `dst_dir == MPR_DIR_OUT` (map.c:2453-2456); the key prefix is `@src` for slot 0 and `@src.<n>` for slot n > 0 (slot.c:180-186). No `@slot` (map.c:2437). Preceded in the bundle by `/signal "a.1/out" ...` (network.c:1316-1321).

### 1.6 Handling `/mapTo` and `/mapped` (the READY / ACTIVE state machine)

`handler_map_to` (network.c:1977-2028): `find_map(..., MPR_LOC_ANY, ADD | UPDATE)`. On A this creates the map from B's `/mapTo` using the received `@id` (network.c:1739-1785 then 1862-1868): an `@id` whose upper 32 bits equal a local device id but is unknown locally is ignored as "possibly deleted" (network.c:1776-1784). Creating the map at A also creates A's link to B and therefore sends `/b.1/subscribe "device"` (step 5). If the map is not ACTIVE its properties are applied (`mpr_map_set_from_msg`, network.c:1993-1999). If the map then has status READY, the handler sends `/mapped` to the peer (with `/signal` for the local signals first): on the source side to the destination link admin address (network.c:2005-2015), on the destination side to each source link admin address (network.c:2016-2025).

`mpr_map_set_from_msg` (map.c:2156-2343) does, in order:

1. Version guard: if the map is local (`locality != 0`) and the message has `@version` lower than the local map version, property updates are skipped (map.c:2163-2170). Status is still re-evaluated.
2. On the source side (`dst slot dir == MPR_DIR_OUT`), `@slot` overwrites the source slot ids if its length equals `num_src` (map.c:2172-2180). This is how A learns B's slot id.
3. Slot props for remote signals: `@<slot>@length` and `@<slot>@type` are copied into the remote signal record; `@<slot>@direction` and `@<slot>@num_inst` are also applied (slot.c:117-174). Props for local signals are ignored (slot.c:122).
4. Local-map props (expression, process location) as in 1.3.
5. `mpr_local_map_update_status` when not READY (map.c:2336-2339).

`mpr_local_map_update_status` (map.c:1931-1993): READY requires every slot to have `MPR_SLOT_DEV_KNOWN | MPR_SLOT_SIG_KNOWN | MPR_SLOT_LINK_KNOWN` (map.c:28, 1939-1946). Per slot (`mpr_slot_get_status`, slot.c:414-434): device known (always true for a remote device record, device.c:346-349), signal known (`length != 0 && type != 0` on the signal record), link known (signal is local, or the link has a data UDP address, i.e. `/device` was received, link.c:79-82). When READY it: allocates values, generates or compiles the expression (`set_expr(map, map->expr_str)`, map.c:1963), sets `MPR_MAP_STATUS_READY`, attaches the slots to the local signals, sets `use_inst` default (any instanced signal, map.c:1977-1982), sets `protocol` default to TCP if `use_inst` else UDP unless already set (map.c:1984-1987), and initialises the slot messages (map.c:1990).

`handler_mapped` (network.c:2031-2175): `find_map(..., 0, UPDATE)` (no creation for devices that are not subscribed). Computes `loc` from `@process_loc` (and forces DST if the expression contains `y{-`). If `loc` is NOT one of this side's localities, the properties are applied (`mpr_map_set_from_msg(map, props)`), otherwise only the status is re-checked with `mpr_map_set_from_msg(map, 0)` (network.c:2069-2079). This makes the processing side authoritative for the expression. Then for a local map: if READY and not ACTIVE, `mpr_local_map_activate` and send `/mapped` to the peer (network.c:2085-2106); finally inform subscribers (`/signal`, `/mapped` via `mpr_net_use_subscribers`, network.c:2108-2172). A `/mapped` for an already ACTIVE map does not produce a reply to the peer, which terminates the exchange.

Typical convergence: B becomes READY on A's `/mapTo` (it learns `@src@length/@src@type` and its link is connected) and replies `/mapped` (not yet ACTIVE). A becomes READY when handling that `/mapped` (its link is connected by then), activates, replies `/mapped`. B activates on it and replies `/mapped`; A ignores it because already ACTIVE.

What each side must hold before sending `/mapped` (`mpr_map_send_state` refuses `/mapped` if not READY, map.c:2357-2358):

- A (source, processing side by default): map id (from B's `@id`), B's source slot id (from `@slot`, needed only for destination processing), destination signal length and type (from `@dst@length`/`@dst@type` or from B's `/signal`), destination min/max if a default linear expression is wanted (from B's `/signal`), link connected (data address and admin address from B's `/device`), compiled expression.
- B (destination): map id (generated locally), source signal length and type (from `@src@length`/`@src@type` or A's `/signal`), link connected (from A's `/device`). B does not compile the expression when processing is at the source (map.c:1876-1889).

Activation (`mpr_local_map_activate`, map.c:1995-2092) sets `MPR_STATUS_ACTIVE` and clears STAGED/REMOVED (map.c:2004).

### 1.7 Map properties serialised in `/mapTo` and `/mapped`

For a local map, `mpr_obj_add_props_to_msg` serialises the staged table (normally empty for network-created maps) then the synced table (object.h:71-72, table.c:864-879). The synced table is sorted by property enum index, then extra keys (table.c:37-56). A record is emitted only if it is marked SET and not local-access-only (table.c:752-755). Map records come from `relink_props` (map.c:187-218). Resulting order and types:

| Key | Type | Value | Notes |
|---|---|---|---|
| `@allow_origin` | s | `"all"` | hidden list sent as `"all"` by default (map.c:194-196, table.c:839-844) |
| `@block_origin` | s | `"none"` | empty list (table.c:845-847) |
| `@bundle` | i | 0 for maps created from the network, 1 for maps created with `mpr_map_new` (map.c:421) | not used anywhere for data |
| `@expr` | s | expression | only once set (indirect string, null skipped, table.c:764) |
| `@muted` | T or F | false by default | bool as OSC T/F (table.c:732-739) |
| `@num_sigs_in` | i | 1 | |
| `@process_loc` | s | `"src"` or `"dst"` | (table.c:814-818, property.c:61-68) |
| `@protocol` | s | `"osc.udp"` or `"osc.tcp"` | only after READY or if provided (map.c:211-212, 1984-1987) |
| `@use_inst` | T or F | false here | only after READY or if provided (map.c:214-215, 1977-1982) |
| `@version` | i | map version | |
| extra `@<key>` | any | user properties | `var@...` expression variables are local-only and never sent (map.c:1419-1421) |

`@id` (`h`) is always added explicitly right after the names (map.c:2394-2398). `@status`, `@is_local`, `@data` are local-access only and never sent. Receivers do not depend on the order.

Minimum set for a Rust peer to interoperate:

- In `/mapTo` sent by a destination: names, `@id` h, `@slot` i (needed for destination processing), `@dst@length` i and `@dst@type` c (or send a `/signal` with `@length`/`@type` before it), and `@expr` if one was requested. Also send a `/signal` with `@min`/`@max` first if you want C to generate the linear default.
- In `/mapTo` sent by a source: names, `@id` h, `@src@length` i, `@src@type` c.
- In `/mapped`: names and `@id` h (the C side finds the map by id or names, network.c:2041). Include `@process_loc` and `@expr` when you are the processing side so the peer stores the expression. Do not send a `@version` lower than the peer's map version or your property updates are dropped (map.c:2163-2170).

### 1.8 `/ping` (link clock sync)

Sent by `send_ping` (link.c:314-343) to the link admin address, in a bundle whose timetag is the sender's current time plus its local clock offset (`mpr_net_use_mesh(net, link->addr.admin, &now)`, link.c:338; network.c:851-859, 820-831). Path `/ping`, type tag `,hiid`, handler registered only for exactly `"hiid"` (network.c:190):

1. `h`: id of the sending local device (link.c:330).
2. `i`: sent message id, incremented per ping, wraps to 0 if negative (link.c:331-333).
3. `i`: id of the last ping received from the peer on this link, `-1` initially (link.c:111, 334).
4. `d`: seconds elapsed since the last ping from the peer was received, 0 if none (link.c:325-328, 335).

When sent: on `mpr_link_connect` (link.c:166-170 → link.c:501-505), as a reply in `mpr_link_update_clock` while the received `sent_id < 8` (link.c:451-453), and from `mpr_net_maybe_send_ping` every 5 to 8 s (network.c:973-984) via `mpr_link_housekeeping`, but only if the link has maps (link.c:501-505).

Receiving (`handler_ping`, network.c:2386-2413): looks up the remote device by the int64 id; if unknown the ping is ignored. Uses the bundle timetag as remote time (`lo_message_get_timestamp`) and updates the clock offset of the remote device (link.c:391-454). The offset is later added to outgoing data timetags (link.c:198-206).

Is it needed before data flows? No: nothing in the READY/ACTIVE path checks pings. It is needed to keep the map alive: `mpr_link_housekeeping` (link.c:466-506) removes a link when no ping has been received for more than `TIMEOUT_SEC` = 10 s (graph.h:15). The first expiry marks the link tentatively if a ping was ever received (`rcvd.msg_id > 0`), the next one removes it; if no ping was ever received the link is removed at the first expiry, which happens about 20 s after creation (grace `now + 10`, link.c:125). Removing the link removes its maps with status EXPIRED (link.c:483-496, graph.c:692-695) and sends `/device` to subscribers. So a Rust peer must answer and send `/ping` periodically (every few seconds) to every peer it has maps with.

## 2. Processing location, ids, and state

### 2.1 Default processing location

Source. `mpr_local_map_init`: `process_loc = (MPR_LOC_BOTH == locality || one_src) ? MPR_LOC_SRC : MPR_LOC_DST` (map.c:181-182). For a single source it is always `one_src`. It switches to destination when: `@process_loc "dst"` is received (map.c:2114-2123), the expression contains `y{-` (map.c:2108-2110, also in `handler_mapped` network.c:2062-2067 and `mpr_local_map_get_process_loc_from_msg` map.c:2755-2777), or the compiled expression needs destination history (`out_mem > 1`, map.c:1520-1530). Convergent maps with sources on different devices always process at the destination (map.c:2105-2107).

### 2.2 What each side stores

Both sides keep a full local map record: id, names, slots (source slot id, destination slot id `-1`), locality, `process_loc`, `protocol`, `use_inst`, `muted`, `version`, expression string, and a link to the peer (`addr.admin`, `addr.data.udp`, `addr.data.tcp`). Only the processing side compiles the expression and allocates evaluation memory (map.c:1876-1889, 1351-1355). The non-processing side keeps the expression string only to echo it (map.c:1878-1880).

### 2.3 Map id generation and agreement

The id is generated only by the destination device (map.c:147-154): `mpr_dev_generate_unique_id(dst_dev)` = `mpr_graph_generate_unique_id(graph) | dev->obj.id` when the device is registered (device.c:950-958). The device id is `crc32(name) << 32` (id.h:15-16, device.c:825), so the upper 32 bits are the destination device name hash and the lower 32 bits are the destination process' graph `resource_counter`, pre-incremented on every id request (signals, links, slots, maps) (graph.c:1166-1169). The loop retries until the id is not already used (map.c:150-152). The source adopts the id received in `@id` of `/mapTo` (network.c:1735-1795, graph.c:778-779). There is no negotiation: the destination's id wins. Slot ids are likewise generated by the destination (graph counter, map.c:241) and transmitted in `@slot`.

### 2.4 Staged map timeout

Every ~2 s (`mpr_net_maybe_send_ping`, network.c:946-950) `mpr_graph_cleanup` (graph.c:218-267) handles non-ACTIVE local maps when `staged_maps` is non-zero: a map that is not READY gets EXPIRED and is removed at the next pass; READY maps have a two-step countdown (`mpr_map_status_decr`, map.c:2821-2828). So the handshake should complete within a few seconds. Note: `staged_maps` is only incremented by `mpr_graph_add_obj` (graph.c:1160-1161) and by `mpr_graph_housekeeping` for removed maps (graph.c:955-960), not by the network path `mpr_graph_add_map`, so in practice the cleanup may not run for network-created maps (uncertain, see summary).

## 3. Signal data messages

### 3.1 Transport

Data goes from A's device data socket to B's device data port: `mpr_link_process_bundles` sends `lo_send_bundle_from(link->addr.data.udp, <A SERVER_DATA_UDP>, bundle)` or the TCP equivalent (link.c:219-248). The destination is `host:@port` from B's `/device` (link.c:146-153). The protocol is the map `protocol` passed to `mpr_link_add_msg` (map.c:1292, 999): UDP by default, TCP if `@protocol "osc.tcp"` was set or `use_inst` is true (map.c:1984-1987). For TCP liblo uses its stream framing (4-byte big-endian length prefix per packet).

Data is always sent inside an OSC bundle; one bundle per link per protocol per processing cycle (link.c:187-213). Timetag: the device time of the update plus the estimated clock offset of the remote device (`mpr_time_add_dbl(&t, offset)`, link.c:196-206).

### 3.2 Message format when the source processes (default)

A evaluates the expression and builds the destination slot message (`mpr_slot_build_msg(m->dst, dst_val, i, id_map)`, map.c:1247-1248), then sends it through the destination slot link (`mpr_local_slot_send_msg(m->dst, NULL, ...)`, map.c:1291-1293, slot.c:436-449).

- Path: the destination signal path, `"/" + signal name` without the device name, i.e. `/in` (slot.c:447, signal.c:734-735, signal.c:1978-1981).
- Arguments: the destination slot message is cleared without a slot tag because the destination slot id is `-1` (slot.c:470-483). Since the map does not use instances, `id_map` is null and no `@in` is added (map.c:1131-1139, slot.c:489-493). Then the value vector in the destination type and length, with nil (`N`) for unknown elements (value.c:516-543).

Example for `y=x*10+1` with `x = 1.0`: bundle(timetag) containing `/in ,f 11.0`.

### 3.3 Message format when the destination processes

A does not evaluate. When `a.1/out` is updated, the raw value is put in the source slot message without coercion (`mpr_slot_build_msg(src_slot, sig->value, inst_idx, ...)`, signal.c:293-299). That message starts with `"@sl" <slot id>` because the source slot is `MPR_DIR_OUT` on A with a non-negative id (slot.c:470-483); the id is B's slot id received in `@slot` (map.c:2172-2180). In `mpr_map_process` A forwards it through the destination link (map.c:986-999).

- Path: `/in` (destination signal path).
- Args: `,sif` = `"@sl"`, `<int32 slot id>`, `<raw source value(s) in source type>`. With instances an `"@in" <int64 GID>` pair would follow `@sl` (signal.c:347-360).

### 3.4 What the receiver checks

`mpr_sig_osc_handler` (signal.c:363-650):

- Optional leading `"@sl" i` (signal.c:396-404), then optional `"@in" h` (signal.c:406-418); any other string where a property is expected aborts (signal.c:414-417).
- Without `@sl`: values are checked against the destination signal: there must be at least `length` args and each must be exactly the signal type or `N` (`check_types`, signal.c:141-152, 444-447). No map lookup is done, so B accepts `/in ,f` from any sender, mapped or not. The value is applied to the active instance(s) and the signal handler is called with `MPR_STATUS_UPDATE_REM` (signal.c:584-649).
- With `@sl`: the slot is searched among the maps of the signal (`mpr_map_get_src_slot_by_id`, map.c:2796-2805; signal.c:420-432), the map must be ACTIVE and not REMOVED (signal.c:433-435), values are checked against the source signal's type and length (signal.c:437-441), stored in the slot, and the map is marked updated so the destination evaluates it on its next processing cycle (signal.c:611-627).
- An all-nil vector means release (signal.c:567-596).

Type matching is strict: a float signal only accepts `f` (or `N`). The source side must therefore send exactly the destination type when it processes, and its own type when the destination processes.

### 3.5 Mute

Muted maps are not evaluated at the processing side (map.c:1007-1010). When the destination processes, the source still forwards raw values (map.c:986-999) and the destination skips evaluation.

## 4. Expression

### 4.1 Property and transmission

The expression is the map property `@expr` (string), alias `@expression` on input (property.c:30, 131-132). A requested expression travels `/map` (graph to B), is stored at B (map.c:2138-2142) and echoed in B's `/mapTo` to A (synced table, section 1.7). A compiles it when READY (map.c:1963, set_expr map.c:1866-1929) and sends it back in `/mapped`. The processing side is authoritative: a peer applies `@expr` from `/mapped` only if it is not the processing side (network.c:2069-2079).

### 4.2 Default expression and when it is generated

Generated at the processing side when the map becomes READY, if no expression is set or the string contains `linear` (`set_expr`, map.c:1891-1897; `set_linear`, map.c:1641-1864). It is not generated at the non-processing side (map.c:1876-1889).

With no expression, `set_linear` reads `@min` and `@max` of the source signal and of the destination signal record (map.c:1786-1798). For the remote signal these come from the `/signal` message the peer sends before `/mapTo`/`/mapped` (handler_sig, network.c:1470-1495). If all four are known it generates (map.c:1842-1858), e.g. for source range 0 to 1 and destination range 0 to 100:

```
sMin=0;sMax=1;dMin=0;dMax=100;sRange=sMax-sMin;m=(dMax-dMin)/sRange;b=dMin;b=(dMin*sMax-dMax*sMin)/sRange;y=m*x+b;
```

Numbers are printed with `%g` with trailing zeros trimmed; vectors as `[a,b]` (map.c:1576-1619). If any of the four extrema is missing it falls back to `y=x` for equal or larger destination length, `y=x[0]` or `y=x[0:n-1]` when the source is longer (map.c:1800-1815). With the user string `linear(x,sMin,sMax,dMin,dMax)` the same template is used with `?` (calibrate) and `-` (keep) placeholders (map.c:1651-1772). Generated expression variables (`sMin`, `m`, ...) are stored as local-only `var@...` records and never sent (map.c:1419-1421).

If compilation fails and there was no previous expression, the map gets status EXPIRED (map.c:1907-1918).

## 5. Unmapping and logout

### 5.1 `/unmap`

Third party: `mpr_map_release` sends on the bus (map.c:434-447) `mpr_map_send_state(m, -1, MSG_UNMAP, 0)`, format (map.c:2401-2406): names (`"a.1/out" "->" "b.1/in"`), `"@id" h` if known, `"@version" i`. Nothing else.

`handler_unmap` (network.c:2271-2369), run on both A and B (it is a bus handler): `find_map(..., MPR_LOC_ANY, FIND)` (no creation). Ignored if the map already has REMOVED (network.c:2284-2287). Version check only if the last two args are `"@version" i`: ignored when lower than the local version (network.c:2289-2296). Then:

1. Subscribers of the local device(s) get `/unmapped` and the updated `/signal` (network.c:2300-2331).
2. If the destination is local (B): `/unmap` is sent unicast to each source link admin address, format `"b.1/in" "<-" "a.1/out" "@id" h "@version" i` (network.c:2336-2345). If the destination is remote (A), the code would forward `/unmap` to the destination only when the map already has REMOVED (network.c:2348-2352), which cannot happen because of the early return above, so A never forwards.
3. The map gets `REMOVED | EXPIRED` (not ACTIVE anymore for data, signal.c:186-189, 228-232) and is freed later by `mpr_graph_housekeeping`/`mpr_graph_cleanup` (network.c:2358-2366, graph.c:950-962, graph.c:243-246).

So each side may receive `/unmap` twice (bus from the graph, unicast from B); the second is ignored.

### 5.2 `/unmapped`

Same format as `/unmap` (map.c:2401-2406). Sent only to the device's subscribers (`mpr_net_use_subscribers`, network.c:2308-2310, 2323-2325), never to the peer device. `handler_unmapped` (network.c:2372-2384) only removes non-local maps (graph-side records).

After unmapping, the link keeps existing with zero maps, stops pinging (link.c:501-505) and is removed by timeout ~10 s later (link.c:474-497).

### 5.3 `/logout`

A leaving device first removes its signals, sending `/signal/removed "a.1/out"` to its subscribers and, once per link with a map involving the signal, unicast to the peer admin address (signal.c:828-856); then sends `/logout "a.1"` on the bus (device.c:264-273) and frees its links locally (device.c:275-281).

`handler_logout` (network.c:1367-1401) on B: if the device record is known and remote, unsubscribe (only sends `/a.1/subscribe ... @lease 0` if B's graph had a subscription record, graph.c:1023-1036) and `mpr_graph_remove_dev(..., MPR_STATUS_REMOVED)` which removes all maps, links and signals of that device without sending any message to the network (graph.c:556-590). Then `mpr_local_dev_handler_logout` removes any remaining link and frees the ordinal hint (device.c:1395-1411). No `/unmapped` is sent to subscribers on this path.

## 6. Timetags and clock sync on the data path

- Data bundles carry timetag `device time + estimated offset of the remote device` (link.c:196-206). The offset comes from `/ping` exchanges (link.c:391-454); with no pings it is 0.
- The receiver stores the bundle timetag via the bundle start handler `mpr_net_bundle_start` (network.c:225-229, installed only on device data servers, network.c:479, 497) and uses it as the value timestamp for direct updates (signal.c:392). For slot updates (destination processing) it uses its own local time instead (signal.c:619-620).
- There is no rejection of late, early or out-of-order messages: it is an explicit TODO (signal.c:450-454), and liblo queueing is disabled so future timetags are dispatched immediately (network.c:477, 495).
- A bare message outside a bundle is accepted too; its timestamp is then whatever the last bundle time was (network.c:231-234). Sending inside a bundle is what C does and is recommended.
- `/sync` is unrelated to map data and is not required for it.
