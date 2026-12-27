package app.beam.android

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

// ------------------------------------------------------------------ the hub

/** Home: the apps inside Beam, the link to the PC, and the shared clipboard. */
@Composable
fun HubScreen(state: BeamState, onOpen: (String) -> Unit, say: (String?) -> Unit, top: @Composable () -> Unit) {
    val context = LocalContext.current
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        top()
        LinkCard(state) { onOpen(if (state.connected != null) "transfer" else "radar") }
        val tiles = listOf(
            Tile("transfer", "Transfer", "Photos and files, no data used", R.drawable.ic_transfer),
            Tile("remote", "Remote", if (state.connected != null) "Control ${state.connected!!.name}" else "Your phone drives your PC", R.drawable.ic_remote),
            Tile("grab", "Grab", "Save videos from links", R.drawable.ic_tab_grab),
            Tile("status", "Status", "Save WhatsApp statuses", R.drawable.ic_status),
            Tile("", "More soon", "Notifications, SMS, OTPs", R.drawable.ic_plus),
        )
        tiles.chunked(2).forEachIndexed { row, pair ->
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                pair.forEachIndexed { col, t -> AppTile(t, index = row * 2 + col, modifier = Modifier.weight(1f)) { onOpen(t.key) } }
                if (pair.size == 1) Spacer(Modifier.weight(1f))
            }
        }
        ClipCard(state, onSend = { say(Beam.sendClipboard(context, explicit = true)) }, onToggle = { BeamCore.setSetting("clip_sync", it) })
    }
}

private data class Tile(val key: String, val name: String, val sub: String, val icon: Int)

@Composable
private fun AppTile(t: Tile, index: Int, modifier: Modifier, onClick: () -> Unit) {
    val soon = t.key.isEmpty()
    val enter = remember { Animatable(0f) }
    LaunchedEffect(Unit) {
        delay(index * 70L)
        enter.animateTo(1f, tween(450, easing = FastOutSlowInEasing))
    }
    Column(
        modifier
            .graphicsLayer { alpha = enter.value * (if (soon) .6f else 1f); translationY = (1 - enter.value) * 40f }
            .heightIn(min = 138.dp)
            .clip(RoundedCornerShape(20.dp))
            .background(if (soon) Color.Transparent else Card)
            .drawBehind {
                if (!soon) drawRect(Brush.radialGradient(listOf(Amber.copy(alpha = .16f), Color.Transparent), center = Offset(size.width - 10f, 10f), radius = size.width * .45f))
            }
            .border(1.dp, Line, RoundedCornerShape(20.dp))
            .clickable(enabled = !soon, onClick = onClick)
            .semantics { contentDescription = t.name }
            .padding(16.dp),
    ) {
        Box(
            Modifier.size(42.dp).clip(RoundedCornerShape(12.dp)).background(if (soon) Color.Transparent else AmberBg)
                .border(1.dp, if (soon) Line2 else Color(0xFF3A2C12), RoundedCornerShape(12.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Image(painterResource(t.icon), null, Modifier.size(21.dp), colorFilter = ColorFilter.tint(if (soon) Muted else Amber))
        }
        Spacer(Modifier.height(22.dp))
        Text(t.name, fontWeight = FontWeight.Bold, fontSize = 17.sp, color = Text1)
        Text(t.sub, fontSize = 12.sp, color = Muted, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun LinkCard(state: BeamState, onClick: () -> Unit) {
    val c = state.connected
    val ping = rememberInfiniteTransition(label = "ping").animateFloat(0f, 1f, infiniteRepeatable(tween(1800, easing = LinearEasing)), label = "p")
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(18.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(18.dp))
            .clickable(onClick = onClick).padding(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val dot = if (c != null) Ok else Amber
        Canvas(Modifier.size(22.dp)) {
            drawCircle(dot.copy(alpha = (1 - ping.value) * .6f), radius = size.minDimension / 2 * (.4f + ping.value * .6f))
            drawCircle(if (c != null) Ok else Color(0xFF6E7683), radius = size.minDimension / 5)
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            val (title, sub) = when {
                c != null -> "Connected to ${c.name}" to "Encrypted, straight over your Wi-Fi"
                state.paired.isNotEmpty() -> "${state.paired[0].name} isn't around" to "Open Beam on it, on the same Wi-Fi or hotspot"
                state.nearby.isNotEmpty() -> "Pair your PC" to "${state.nearby[0].name} is nearby. Tap to pair"
                else -> "Pair your PC" to "Tap to find it on the radar"
            }
            Text(title, fontWeight = FontWeight.SemiBold, color = Text1, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(sub, color = Muted, fontSize = 12.sp)
        }
        Image(painterResource(R.drawable.ic_back), null, Modifier.size(18.dp).graphicsLayer { rotationZ = 180f }, colorFilter = ColorFilter.tint(Muted))
    }
}

@Composable
private fun ClipCard(state: BeamState, onSend: () -> Unit, onToggle: (Boolean) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Shared clipboard", fontWeight = FontWeight.SemiBold, fontSize = 14.sp, color = Text1, modifier = Modifier.weight(1f))
            Switch(
                checked = state.clipSync, onCheckedChange = onToggle,
                colors = SwitchDefaults.colors(checkedTrackColor = Amber, checkedThumbColor = Ink, uncheckedTrackColor = Color(0xFF2E333D), uncheckedBorderColor = Color.Transparent),
                modifier = Modifier.semantics { contentDescription = "Share clipboard with your PC" },
            )
        }
        Column(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Color(0xFF12151A)).border(1.dp, Line, RoundedCornerShape(16.dp)).padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            val clip = state.lastClip
            if (clip != null) {
                Text(clip.text, color = Text1, fontFamily = FontFamily.Monospace, fontSize = 13.sp, maxLines = 3, overflow = TextOverflow.Ellipsis)
                Text(
                    (if (clip.direction == "in") "From ${clip.peer} · on this phone's clipboard" else "Sent to ${clip.peer}") + " · " + ago(clip.at),
                    color = if (clip.direction == "in") Ok else Muted, fontSize = 11.5.sp,
                )
            } else {
                Text(
                    if (state.clipSync) "Copy on your PC and it's ready to paste here. Copy here, then open Beam (or tap below) and it's on your PC."
                    else "Clipboard sharing is off.",
                    color = Muted, fontSize = 13.sp,
                )
            }
            OutlinedButton(
                onClick = onSend, enabled = state.connected != null, shape = RoundedCornerShape(12.dp),
                border = BorderStroke(1.dp, Line2), modifier = Modifier.fillMaxWidth().height(44.dp),
            ) {
                Image(painterResource(R.drawable.ic_copy), null, Modifier.size(16.dp), colorFilter = ColorFilter.tint(if (state.connected != null) Amber else Muted))
                Spacer(Modifier.width(8.dp))
                Text(if (state.connected != null) "Send clipboard to ${state.connected!!.name}" else "Send clipboard", color = if (state.connected != null) Text1 else Muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        Text("Tip: select text in any app and pick \"Beam to PC\", or add the \"Send clipboard\" Quick Settings tile.", color = Muted, fontSize = 11.5.sp)
    }
}

// ----------------------------------------------------------------- the radar

/** A circular scan of the devices around; tap one to pair. */
@Composable
fun RadarScreen(state: BeamState, onBack: () -> Unit, say: (String?) -> Unit) {
    var calling by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(state.paired.size) { calling = null }
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        ScreenTop("Devices", onBack)
        val everyone = state.nearby + state.paired.filter { it.nearby }
        Radar(everyone, calling) { d ->
            if (d.paired) {
                say("${d.name} is paired and connected.")
            } else {
                calling = d.id
                say(BeamCore.pairWith(d.id, null))
            }
        }
        Text(
            when {
                state.nearby.isNotEmpty() -> "Tap a device to pair. Both screens will show the same four words."
                everyone.isNotEmpty() -> "Your PC is here and paired. Other devices with Beam open will appear too."
                else -> "Open Beam on your PC, on the same Wi-Fi as this phone (or connect the PC to this phone's hotspot). It appears here. Tap it to pair."
            },
            color = Muted, fontSize = 13.sp, textAlign = TextAlign.Center, modifier = Modifier.widthIn(max = 340.dp),
        )
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Paired", fontWeight = FontWeight.SemiBold, fontSize = 14.sp, color = Text1)
            if (state.paired.isEmpty()) Text("Nothing paired yet.", color = Muted, fontSize = 13.sp)
            state.paired.forEach { d -> PairedRow(d) { say(BeamCore.forget(d.id)) } }
        }
    }
}

@Composable
private fun PairedRow(d: Device, onForget: () -> Unit) {
    var confirm by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(14.dp)).padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Image(painterResource(if (d.platform == "android") R.drawable.ic_phone else R.drawable.ic_pc), null, Modifier.size(20.dp), colorFilter = ColorFilter.tint(Text1))
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(d.name, color = Text1, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(if (d.nearby) "Connected" else "Not around", color = if (d.nearby) Ok else Muted, fontSize = 12.sp)
        }
        TextButton(onClick = { confirm = true }) { Text("Forget", color = Muted) }
    }
    if (confirm) {
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { confirm = false },
            title = { Text("Forget ${d.name}?") },
            text = { Text("It won't be able to send to this phone, control anything, or receive from it, until you pair again.") },
            confirmButton = { TextButton(onClick = { confirm = false; onForget() }) { Text("Forget") } },
            dismissButton = { TextButton(onClick = { confirm = false }) { Text("Keep") } },
            containerColor = Card,
        )
    }
}

@Composable
fun ScreenTop(title: String, onBack: () -> Unit, trailing: @Composable () -> Unit = {}) {
    Row(Modifier.fillMaxWidth().padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(
            Modifier.size(40.dp).clip(RoundedCornerShape(12.dp)).clickable(onClick = onBack).semantics { contentDescription = "Back" },
            contentAlignment = Alignment.Center,
        ) { Image(painterResource(R.drawable.ic_back), null, Modifier.size(20.dp), colorFilter = ColorFilter.tint(Text1)) }
        Spacer(Modifier.width(6.dp))
        Text(title, fontWeight = FontWeight.Bold, fontSize = 20.sp, color = Text1, modifier = Modifier.weight(1f))
        trailing()
    }
}

/** A stable angle for each device, so blips don't jump around. */
private fun angleOf(id: String): Double {
    var h = 0L
    for (c in id.take(8)) h = (h * 31 + c.code) and 0xffffffffL
    return (h % 360) * PI / 180
}

@Composable
private fun Radar(devices: List<Device>, calling: String?, onTap: (Device) -> Unit) {
    val inf = rememberInfiniteTransition(label = "radar")
    val sweep by inf.animateFloat(0f, 360f, infiniteRepeatable(tween(3600, easing = LinearEasing)), label = "sweep")
    val ping by inf.animateFloat(0f, 1f, infiniteRepeatable(tween(2400, easing = LinearEasing)), label = "ping")
    BoxWithConstraints(Modifier.fillMaxWidth().widthIn(max = 360.dp).aspectRatio(1f)) {
        val side = maxWidth
        Canvas(Modifier.fillMaxSize()) {
            val r = size.minDimension / 2
            val c = center
            drawCircle(Brush.radialGradient(listOf(Color(0xFF171B22), Color(0xFF12151A), Bg), c, r), r)
            drawCircle(Line, r, style = Stroke(1.dp.toPx()))
            drawCircle(Color(0xFF222731), r * .88f, style = Stroke(1.dp.toPx(), pathEffect = PathEffect.dashPathEffect(floatArrayOf(10f, 8f))))
            drawCircle(Color(0xFF222731), r * .6f, style = Stroke(1.dp.toPx()))
            drawCircle(Color(0xFF222731), r * .3f, style = Stroke(1.dp.toPx()))
            drawLine(Color(0xFF1C2129), Offset(c.x, r * .08f), Offset(c.x, size.height - r * .08f), 1.dp.toPx())
            drawLine(Color(0xFF1C2129), Offset(r * .08f, c.y), Offset(size.width - r * .08f, c.y), 1.dp.toPx())
            // The sweep: a soft amber wedge with a bright leading edge, turning clockwise.
            rotate(sweep, c) {
                drawCircle(
                    Brush.sweepGradient(
                        0f to Color.Transparent, .75f to Color.Transparent, .8f to Amber.copy(alpha = .03f),
                        .994f to Amber.copy(alpha = .24f), .996f to Color(0xFFFFE3A3), 1f to Color.Transparent, center = c,
                    ),
                    r,
                )
            }
            // This phone, in the middle, sending out a ping.
            drawCircle(Amber.copy(alpha = (1 - ping) * .5f), 26.dp.toPx() * (1 + ping * 1.4f), style = Stroke(1.dp.toPx()))
            drawCircle(Amber.copy(alpha = .12f), 32.dp.toPx())
            drawCircle(Amber, 26.dp.toPx())
        }
        Image(painterResource(R.drawable.ic_phone), null, Modifier.align(Alignment.Center).size(22.dp), colorFilter = ColorFilter.tint(Ink))
        devices.forEach { d ->
            key(d.id) {
                val a = angleOf(d.id)
                val rr = if (d.paired) .30 else .41
                val x = side * (0.5f + (rr * cos(a)).toFloat())
                val y = side * (0.5f + (rr * sin(a)).toFloat())
                Blip(d, d.id == calling, Modifier.offset(x - 45.dp, y - 24.dp)) { onTap(d) }
            }
        }
    }
}

@Composable
private fun Blip(d: Device, calling: Boolean, modifier: Modifier, onTap: () -> Unit) {
    val pop = remember { Animatable(0f) }
    LaunchedEffect(Unit) { pop.animateTo(1f, spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessLow)) }
    val inf = rememberInfiniteTransition(label = "blip")
    val echo by inf.animateFloat(0f, 1f, infiniteRepeatable(tween(if (calling) 900 else 1600, easing = LinearEasing)), label = "echo")
    val beat by inf.animateFloat(1f, if (calling) 1.12f else 1f, infiniteRepeatable(tween(400), RepeatMode.Reverse), label = "beat")
    val ring = if (d.paired) Ok else Amber
    Column(
        modifier.width(90.dp).graphicsLayer { scaleX = pop.value * beat; scaleY = pop.value * beat }
            .clickable(onClick = onTap).semantics { contentDescription = if (d.paired) "${d.name}, paired" else "Pair with ${d.name}" },
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
            if (!d.paired) {
                Canvas(Modifier.size(48.dp)) {
                    drawCircle(Amber.copy(alpha = (1 - echo) * .55f), size.minDimension / 2 * (1 + echo * .8f))
                }
            }
            Box(
                Modifier.size(46.dp).clip(CircleShape).background(if (d.paired) Color(0xFF12261D) else if (calling) AmberBg else Color(0xFF1F242C)).border(1.5.dp, ring, CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                Image(painterResource(if (d.platform == "android") R.drawable.ic_phone else R.drawable.ic_pc), null, Modifier.size(20.dp), colorFilter = ColorFilter.tint(Text1))
            }
        }
        Spacer(Modifier.height(5.dp))
        Text(
            d.name, color = Text1, fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.clip(RoundedCornerShape(8.dp)).background(Bg.copy(alpha = .85f)).padding(horizontal = 8.dp, vertical = 2.dp),
        )
    }
}

fun ago(unixSecs: Long): String {
    val s = System.currentTimeMillis() / 1000 - unixSecs
    return when {
        s < 60 -> "just now"
        s < 3600 -> "${s / 60} min ago"
        s < 86400 -> "${s / 3600} h ago"
        else -> "${s / 86400} d ago"
    }
}
