package com.adbcom.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

private data class ApiEntry(
    val signature: String,
    val summary: String,
)

private data class ApiSection(
    val title: String,
    val subtitle: String,
    val countLabel: String,
    val entries: Map<Int, List<ApiEntry>>,
    val snippets: Map<Int, String>,
)

private val API_LANGS = listOf("Kotlin", "TS", "Python", "Rust")

private val API_SECTIONS = listOf(
    ApiSection(
        title = "1. Connection & Lifecycle",
        subtitle = "init() / connect() / state / peers / LAN failover",
        countLabel = "4 APIs",
        entries = mapOf(
            0 to listOf(
                ApiEntry("Adbcom.init(context) { ... }", "Initialize SDK once in Application.onCreate() with ADB & LAN config."),
                ApiEntry("Adbcom.state: StateFlow<ConnectionState>", "Observe live link state and active transport (USB / LAN)."),
                ApiEntry("Adbcom.peers: StateFlow<List<PeerInfo>>", "Live list of all online Android apps connected to the PC Hub."),
                ApiEntry("Adbcom.transports.connectLan(wsUrl)", "Attach optional LAN WebSocket link for seamless USB-unplug failover."),
            ),
            1 to listOf(
                ApiEntry("const client = await connectSidecar()", "Spawn managed adbcom-daemon on an ephemeral port and connect."),
                ApiEntry("client.peers()", "List all online peers with device model, package, and active links."),
                ApiEntry("client.onPeersChanged(cb)", "Subscribe to peer online, offline, and transport switch events."),
                ApiEntry("client.close()", "Gracefully disconnect and shut down the managed daemon."),
            ),
            2 to listOf(
                ApiEntry("client = connect_sidecar()", "Spawn managed adbcom-daemon and return a ready AdbcomClient."),
                ApiEntry("client.peers()", "Return list of online PeerInfo objects across USB and LAN."),
                ApiEntry("client.on_peers_changed(cb)", "Register callback for live peer join, leave, and link failover."),
                ApiEntry("client.close()", "Close WebSocket control session and stop the sidecar process."),
            ),
            3 to listOf(
                ApiEntry("Hub::builder().with_adb().with_lan_ws().build()", "Start an embedded Hub with USB ADB reverse + LAN WebSocket."),
                ApiEntry("hub.peers().await", "Snapshot of every connected peer and its available transports."),
                ApiEntry("hub.subscribe_events()", "Broadcast stream of PeerOnline, PeerUpdated, and PeerOffline events."),
                ApiEntry("hub.shutdown().await", "Drain active streams and close all transport listeners."),
            ),
        ),
        snippets = mapOf(
            0 to """Adbcom.init(this) {
    enableAdb = true
    adbReversePort = 19527
    appName = "My App"
}
val peers = Adbcom.peers.value""",
            1 to """import { connectSidecar } from "@adbcom/client";

const client = await connectSidecar();
console.log(await client.peers());""",
            2 to """from adbcom import connect_sidecar

with connect_sidecar() as client:
    print(client.peers())""",
            3 to """let hub = Hub::builder()
    .enable_adb(19527)
    .build()
    .await?;
println!("peers: {}", hub.peers().await.len());""",
        ),
    ),
    ApiSection(
        title = "2. Messaging (Send & Subscribe)",
        subtitle = "send() / post() / onMessage() / Subscription.cancel()",
        countLabel = "4 APIs",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).send(payload, to = Target.PC)", "Suspend send of UTF-8 text or raw ByteArray to a target."),
                ApiEntry("channel(ch).post(payload, to = Target.PC)", "Non-blocking fire-and-forget post (ideal for high-rate events)."),
                ApiEntry("channel(ch).onMessage { msg -> ... }", "Subscribe to a channel; returns a cancellable Subscription."),
                ApiEntry("Adbcom.onAnyMessage { msg -> ... }", "Global observer across all incoming DATA channels."),
            ),
            1 to listOf(
                ApiEntry("client.channel(ch).send(payload, { to })", "Send text or Uint8Array to one peer, peer list, or Target.ALL."),
                ApiEntry("client.channel(ch).onMessage(cb)", "Subscribe to incoming messages on a named channel."),
                ApiEntry("client.onAnyMessage(cb)", "Listen to all inbound DATA messages from connected peers."),
                ApiEntry("sub.cancel()", "Unsubscribe immediately and release handler resources."),
            ),
            2 to listOf(
                ApiEntry("client.channel(ch).send(payload, to=...)", "Send str or bytes to one peer, sequence of peers, or Target.ALL."),
                ApiEntry("client.channel(ch).on_message(cb)", "Subscribe to a channel; returns Subscription with .cancel()."),
                ApiEntry("client.on_any_message(cb)", "Receive every inbound DATA frame across all channels."),
                ApiEntry("sub.cancel()", "Stop receiving messages on this subscription."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).send(dst, payload).await", "Send raw bytes or UTF-8 payload to a peer or broadcast."),
                ApiEntry("hub.channel(ch).on_message(handler)", "Register async listener for incoming channel messages."),
                ApiEntry("hub.on_any_message(handler)", "Observe all unidirectional DATA frames routed through Hub."),
                ApiEntry("sub.cancel()", "Drop or cancel subscription handle to unregister."),
            ),
        ),
        snippets = mapOf(
            0 to """val sub = Adbcom.channel("chat").onMessage { msg ->
    println("${'$'}{msg.src}: ${'$'}{msg.text}")
}
Adbcom.channel("chat").send("hello", to = Target.ALL)
sub.cancel()""",
            1 to """const sub = client.channel("chat").onMessage((msg) => {
  console.log(msg.src, msg.text);
});
await client.channel("chat").send("hello", { to: Target.ALL });
sub.cancel();""",
            2 to """sub = client.channel("chat").on_message(lambda m: print(m.src, m.text))
client.channel("chat").send("hello", to=Target.ALL)
sub.cancel()""",
            3 to """hub.channel("chat").send(Target::All, b"hello").await?;""",
        ),
    ),
    ApiSection(
        title = "3. Request / Reply RPC",
        subtitle = "request(timeoutMs) / onRequest() / structured errors",
        countLabel = "2 APIs",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).request(data, to, timeoutMs)", "Bidirectional RPC returning Payload with automatic timeout."),
                ApiEntry("channel(ch).onRequest { req -> Payload }", "Register async RPC handler; thrown errors return structured ERR."),
            ),
            1 to listOf(
                ApiEntry("client.channel(ch).request(data, { to, timeoutMs })", "Await typed Payload reply (.text, .bytes, .json())."),
                ApiEntry("client.channel(ch).onRequest(async (req) => ...)", "Handle incoming Android-to-PC RPC calls seamlessly."),
            ),
            2 to listOf(
                ApiEntry("client.channel(ch).request(data, to, timeout=...)", "Synchronous RPC returning Payload with .text / .bytes / .json()."),
                ApiEntry("client.channel(ch).on_request(handler)", "Register PC-side RPC handler callable from Android."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).request(peer, payload, timeout).await", "Issue multiplexed RPC with automatic req_id correlation."),
                ApiEntry("hub.channel(ch).on_request(handler)", "Handle incoming peer RPCs directly in Rust."),
            ),
        ),
        snippets = mapOf(
            0 to """Adbcom.channel("echo").onRequest { req ->
    Payload.of("echo:${'$'}{req.text}")
}
val reply = Adbcom.channel("echo").request("ping", to = Target.PC)""",
            1 to """const reply = await client.channel("echo").request("ping", {
  to: peerId,
  timeoutMs: 3000,
});
console.log(reply.text);""",
            2 to """reply = client.channel("echo").request("ping", to=peer_id, timeout=3.0)
print(reply.text)""",
            3 to """let reply = hub.channel("echo")
    .request(peer_id, b"ping", Duration::from_secs(3))
    .await?;""",
        ),
    ),
    ApiSection(
        title = "4. Binary Streaming",
        subtitle = "openStream(meta) / onStream() / zero-JSON 64 KB chunks",
        countLabel = "3 APIs",
        entries = mapOf(
            0 to listOf(
                ApiEntry("channel(ch).openStream(to, meta)", "Open zero-JSON binary stream (single peer, list, or Target.ALL)."),
                ApiEntry("channel(ch).onStream { stream -> ... }", "Receive stream.meta once on OPEN, then collect stream.chunks."),
                ApiEntry("stream.reject(reason)", "Early-reject unwanted streams by metadata before transfer finishes."),
            ),
            1 to listOf(
                ApiEntry("const s = await client.channel(ch).openStream({ to, meta })", "Write arbitrary binary chunks with automatic backpressure."),
                ApiEntry("client.channel(ch).onStream(async (stream) => ...)", "Async-iterate incoming chunks with O(1) memory overhead."),
                ApiEntry("stream.reject(reason)", "Close stream early with STREAM_REJECTED error code."),
            ),
            2 to listOf(
                ApiEntry("with client.channel(ch).open_stream(to, meta) as s:", "Context-managed writer that auto-closes with EOF on exit."),
                ApiEntry("client.channel(ch).on_stream(handler)", "Iterate chunk bytes lazily as they arrive over USB or LAN."),
                ApiEntry("stream.reject(reason)", "Reject stream immediately based on stream.meta."),
            ),
            3 to listOf(
                ApiEntry("hub.channel(ch).open_stream(dst, meta).await", "Open outbound binary stream with 64 KiB auto-chunking."),
                ApiEntry("hub.channel(ch).on_stream(handler)", "Handle incoming binary streams with zero per-chunk JSON."),
                ApiEntry("stream.reject(code, msg).await", "Abort incoming stream early with typed protocol error."),
            ),
        ),
        snippets = mapOf(
            0 to """Adbcom.channel("file_drop").openStream(
    to = Target.ALL,
    meta = mapOf("filename" to "demo.bin", "mime" to "application/octet-stream"),
).use { out ->
    out.write(chunkBytes)
}""",
            1 to """const s = await client.channel("file_drop").openStream({
  to: Target.ALL,
  meta: { filename: "demo.bin" },
});
await s.write(chunk);
await s.close();""",
            2 to """with client.channel("file_drop").open_stream(Target.ALL, meta={"filename": "demo.bin"}) as s:
    s.write(chunk_bytes)""",
            3 to """let mut s = hub.channel("file_drop").open_stream(Target::All, meta).await?;
s.write(&chunk).await?;
s.close().await?;""",
        ),
    ),
    ApiSection(
        title = "5. Routing & Targets",
        subtitle = "Target.PC / Target.ALL / peer_id / multi-peer fan-out",
        countLabel = "3 Modes",
        entries = mapOf(
            0 to listOf(
                ApiEntry("Target.PC (\"pc\")", "Address the PC Host / Daemon directly."),
                ApiEntry("Target.ALL (\"*\")", "Broadcast messages or streams to every other online peer."),
                ApiEntry("to = listOf(peerA, peerB)", "Multicast fan-out to an exact subset of peers in one call."),
            ),
            1 to listOf(
                ApiEntry("to: peerId", "Unicast directly to one specific Android app instance."),
                ApiEntry("to: Target.ALL (\"*\")", "Broadcast to every connected Android peer simultaneously."),
                ApiEntry("to: [peerA, peerB]", "Multicast fan-out to a selected subset of peers."),
            ),
            2 to listOf(
                ApiEntry("to=peer_id", "Unicast to a specific Android peer by peer_id."),
                ApiEntry("to=Target.ALL", "Broadcast across all online peers."),
                ApiEntry("to=[peer_a, peer_b]", "Multicast fan-out to multiple selected peers."),
            ),
            3 to listOf(
                ApiEntry("Target::Peer(peer_id)", "Direct unicast over the peer's preferred active link."),
                ApiEntry("Target::All", "Hub-side fan-out to all online peers."),
                ApiEntry("Target::Peers(vec![a, b])", "Selective multicast fan-out without redundant copies."),
            ),
        ),
        snippets = mapOf(
            0 to """// Unicast, Multicast, or Broadcast with the exact same API:
Adbcom.channel("chat").send("one", to = peerA)
Adbcom.channel("chat").send("two", to = listOf(peerA, peerB))
Adbcom.channel("chat").send("all", to = Target.ALL)""",
            1 to """await client.channel("chat").send("one", { to: peerA });
await client.channel("chat").send("two", { to: [peerA, peerB] });
await client.channel("chat").send("all", { to: Target.ALL });""",
            2 to """client.channel("chat").send("one", to=peer_a)
client.channel("chat").send("two", to=[peer_a, peer_b])
client.channel("chat").send("all", to=Target.ALL)""",
            3 to """hub.channel("chat").send(Target::Peers(vec![a, b]), b"two").await?;""",
        ),
    ),
)

@Composable
fun PlaygroundTab(
    onNotify: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val clipboard = LocalClipboardManager.current
    var langIndex by rememberSaveable { mutableIntStateOf(0) }
    var expandedIndex by rememberSaveable { mutableIntStateOf(1) }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        item {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("SDK API Reference", style = AdbComType.title, color = c.text1)
                Text(
                    text = "Consistent channel-based API across Android, TypeScript, Python, and Rust.",
                    style = AdbComType.bodySm,
                    color = c.text2,
                )
                Segmented(
                    options = API_LANGS,
                    selectedIndex = langIndex,
                    onSelect = { langIndex = it },
                    mono = true,
                )
            }
        }

        itemsIndexed(API_SECTIONS) { idx, section ->
            val isOpen = expandedIndex == idx
            AppCard(contentPadding = PaddingValues(0.dp)) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { expandedIndex = if (isOpen) -1 else idx }
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    LcIcon(
                        id = Icons.ChevronRight,
                        tint = if (isOpen) c.accentText else c.text3,
                        size = 16.dp,
                        modifier = Modifier.rotate(if (isOpen) 90f else 0f),
                    )
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = section.title,
                            style = AdbComType.heading,
                            color = c.text1,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = section.subtitle,
                            style = AdbComType.monoXs,
                            color = c.text3,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Tag(section.countLabel)
                }

                if (isOpen) {
                    Divider()
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        val entries = section.entries[langIndex].orEmpty()
                        entries.forEach { entry ->
                            Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                                Text(entry.signature, style = AdbComType.monoSm, color = c.accentText)
                                Text(entry.summary, style = AdbComType.bodySm, color = c.text2)
                            }
                        }

                        val snippet = section.snippets[langIndex].orEmpty()
                        if (snippet.isNotEmpty()) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(c.surface2)
                                    .border(1.dp, c.border, RoundedCornerShape(10.dp))
                                    .padding(12.dp),
                            ) {
                                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Text(API_LANGS[langIndex], style = AdbComType.tag, color = c.text3)
                                        Spacer(Modifier.weight(1f))
                                        Row(
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(6.dp))
                                                .background(c.surface)
                                                .border(1.dp, c.border, RoundedCornerShape(6.dp))
                                                .clickable {
                                                    clipboard.setText(AnnotatedString(snippet))
                                                    onNotify("Copied ${API_LANGS[langIndex]} snippet")
                                                }
                                                .padding(horizontal = 8.dp, vertical = 4.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                                        ) {
                                            LcIcon(Icons.Copy, tint = c.text2, size = 12.dp)
                                            Text("Copy", style = AdbComType.caption, color = c.text2)
                                        }
                                    }
                                    Text(snippet, style = AdbComType.monoXs, color = c.text1)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
