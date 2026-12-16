package app.beam.android

import android.view.HapticFeedbackConstants
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlin.math.sqrt

/** Control the connected PC: touchpad, keyboard, shortcuts, media, slides, power. */
@Composable
fun RemoteScreen(state: BeamState, activity: MainActivity, onBack: () -> Unit, onRadar: () -> Unit) {
    val pc = state.connected ?: state.paired.firstOrNull { it.address != null }
    val link by Beam.remote.collectAsState()
    var mode by rememberSaveable { mutableStateOf("screen") }
    var full by rememberSaveable { mutableStateOf(false) }
    var keyboard by remember { mutableStateOf(false) }

    // Connect while this screen is open; let go when leaving.
    DisposableEffect(pc?.id) {
        if (pc != null) BeamCore.remoteConnect(pc.id)
        onDispose { BeamCore.remoteDisconnect() }
    }
    // Volume keys: PC volume, or next/previous slide on the Slides tab.
    DisposableEffect(mode, link.state) {
        val handler: ((Boolean) -> Boolean)? = if (link.state == "ready") {
            { up: Boolean -> if (mode == "slides") Remote.key(if (up) "left" else "right") else Remote.key(if (up) "volume_up" else "volume_down") }
        } else {
            null
        }
        activity.volumeKeys = handler
        onDispose { activity.volumeKeys = null }
    }

    androidx.activity.compose.BackHandler(enabled = full) { full = false }
    Column(
        Modifier.fillMaxSize().imePadding().then(if (full) Modifier else Modifier.padding(horizontal = 16.dp, vertical = 12.dp)),
        verticalArrangement = Arrangement.spacedBy(if (full) 0.dp else 12.dp),
    ) {
        if (!full) ScreenTop("Remote", onBack) { if (pc != null) LinkChip(link) }
        if (pc == null) {
            NoPc(onRadar)
            return@Column
        }
        if (!full) {
            when (link.state) {
                "denied" -> Problem(link.message ?: "${pc.name} said no.", "Try again") { BeamCore.remoteConnect(pc.id) }
                "closed" -> Problem(link.message ?: "Disconnected from ${pc.name}.", "Reconnect") { BeamCore.remoteConnect(pc.id) }
                "connecting" -> Text("Connecting to ${pc.name}… The first time, click Allow on the PC.", color = Muted, fontSize = 13.sp)
            }
            Segments(mode) { mode = it }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when (mode) {
                "screen" -> ScreenTab(pc, link.state == "ready", full, onFull = { full = it }, onKeyboard = { keyboard = !keyboard })
                "touchpad" -> TouchpadTab(keyboard) { keyboard = !keyboard }
                "media" -> MediaTab()
                "slides" -> SlidesTab()
                else -> PowerTab(pc.name)
            }
        }
        if (keyboard && (mode == "screen" || mode == "touchpad")) Typing { keyboard = false }
    }
}

@Composable
private fun LinkChip(link: RemoteLink) {
    val (label, color) = when (link.state) {
        "ready" -> "Connected" to Ok
        "connecting" -> "Connecting" to Amber
        else -> "Offline" to Muted
    }
    Row(
        Modifier.clip(RoundedCornerShape(10.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(10.dp)).padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(7.dp).clip(CircleShape).background(color))
        Spacer(Modifier.width(6.dp))
        Text(label, color = Text1, fontSize = 12.sp)
    }
}

@Composable
private fun NoPc(onRadar: () -> Unit) {
    Column(Modifier.fillMaxWidth().padding(top = 40.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Image(painterResource(R.drawable.ic_pc), null, Modifier.size(56.dp), colorFilter = ColorFilter.tint(Muted))
        Text("Connect your PC first", fontWeight = FontWeight.Bold, fontSize = 18.sp, color = Text1)
        Text("Open Beam on your PC, on the same Wi-Fi, and pair it from the radar.", color = Muted, fontSize = 13.sp, textAlign = TextAlign.Center)
        Button(onClick = onRadar, shape = RoundedCornerShape(14.dp)) { Text("Open the radar", fontWeight = FontWeight.SemiBold) }
    }
}

@Composable
private fun Problem(message: String, action: String, onRetry: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Color(0xFF2A1414)).border(1.dp, Color(0xFF5A2A2A), RoundedCornerShape(14.dp)).padding(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(message, color = Color(0xFFFFD2CC), fontSize = 13.sp, modifier = Modifier.weight(1f))
        TextButton(onClick = onRetry) { Text(action, color = Amber) }
    }
}

@Composable
private fun Segments(mode: String, onPick: (String) -> Unit) {
    Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(12.dp)).padding(3.dp)) {
        listOf("screen" to "Screen", "touchpad" to "Touchpad", "media" to "Media", "slides" to "Slides", "power" to "Power").forEach { (k, label) ->
            val on = k == mode
            Box(
                Modifier.weight(1f).clip(RoundedCornerShape(9.dp)).background(if (on) Amber else Color.Transparent).clickable { onPick(k) }.padding(vertical = 10.dp)
                    .semantics { contentDescription = "$label tab" },
                contentAlignment = Alignment.Center,
            ) { Text(label, color = if (on) Ink else Muted, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1) }
        }
    }
}

// ------------------------------------------------------------------ touchpad

private data class Ripple(val at: Offset, val id: Long)

@Composable
private fun TouchpadTab(keyboard: Boolean, onKeyboard: () -> Unit) {
    val view = LocalView.current
    val ripples = remember { mutableStateListOf<Ripple>() }
    val scope = rememberCoroutineScope()
    Column(verticalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxSize()) {
        // Shortcuts people reach for most.
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            KeyChip("Esc") { Remote.key("escape") }
            KeyChip("Tab") { Remote.key("tab") }
            KeyChip("Alt+Tab") { Remote.key("tab", Remote.ALT) }
            KeyChip("Copy") { Remote.combo(Remote.CTRL, 'c') }
            KeyChip("Paste") { Remote.combo(Remote.CTRL, 'v') }
            KeyChip("Undo") { Remote.combo(Remote.CTRL, 'z') }
            KeyChip("Desktop") { Remote.combo(Remote.WIN, 'd') }
            KeyChip("Start") { Remote.key("meta") }
            KeyChip("←") { Remote.key("left") }
            KeyChip("→") { Remote.key("right") }
        }
        Box(
            Modifier.weight(1f).fillMaxWidth().clip(RoundedCornerShape(22.dp)).background(Color(0xFF12151A)).border(1.dp, Line, RoundedCornerShape(22.dp))
                .semantics { contentDescription = "Touchpad. Move one finger to move the mouse, tap to click, two fingers to scroll, two-finger tap to right-click." }
                .pointerInput(Unit) { touchpad(onRipple = { p -> val r = Ripple(p, System.nanoTime()); ripples += r; scope.launch { kotlinx.coroutines.delay(500); ripples.remove(r) } }, haptic = { view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK) }) },
        ) {
            Canvas(Modifier.fillMaxSize()) {
                val step = 22.dp.toPx()
                var y = step
                while (y < size.height) {
                    var x = step
                    while (x < size.width) {
                        drawCircle(Color(0xFF1F242C), 1.2.dp.toPx(), Offset(x, y))
                        x += step
                    }
                    y += step
                }
            }
            ripples.forEach { r -> androidx.compose.runtime.key(r.id) { TouchRipple(r.at) } }
            Text("Move · tap to click · two fingers to scroll", color = Color(0xFF5E6672), fontSize = 12.sp, modifier = Modifier.align(Alignment.BottomCenter).padding(12.dp))
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth().height(58.dp)) {
            PadButton("Left", Modifier.weight(1f)) { Remote.click(0) }
            Box(
                Modifier.width(64.dp).fillMaxSize().clip(RoundedCornerShape(16.dp)).background(if (keyboard) Amber else Card).border(1.dp, Line, RoundedCornerShape(16.dp))
                    .clickable(onClick = onKeyboard).semantics { contentDescription = "Keyboard" },
                contentAlignment = Alignment.Center,
            ) { Image(painterResource(R.drawable.ic_keyboard), null, Modifier.size(24.dp), colorFilter = ColorFilter.tint(if (keyboard) Ink else Text1)) }
            PadButton("Right", Modifier.weight(1f)) { Remote.click(1) }
        }
    }
}

@Composable
private fun TouchRipple(at: Offset) {
    val t = remember { Animatable(0f) }
    LaunchedEffect(Unit) { t.animateTo(1f, tween(450)) }
    Canvas(Modifier.fillMaxSize()) {
        drawCircle(Amber.copy(alpha = (1 - t.value) * .35f), 14.dp.toPx() + 30.dp.toPx() * t.value, at)
    }
}

/**
 * One finger moves the pointer (faster swipes go further), a tap clicks, a long
 * press then drag drags, two fingers scroll, a two-finger tap right-clicks.
 */
private suspend fun androidx.compose.ui.input.pointer.PointerInputScope.touchpad(onRipple: (Offset) -> Unit, haptic: () -> Unit) {
    val slop = viewConfiguration.touchSlop
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false)
        onRipple(down.position)
        val start = down.uptimeMillis
        var moved = 0f
        var maxFingers = 1
        var dragging = false
        var restX = 0f
        var restY = 0f
        var scrollRest = 0f
        var last = down.position
        var lastTime = down.uptimeMillis
        var end = down.uptimeMillis
        while (true) {
            val ev = awaitPointerEvent(PointerEventPass.Main)
            val pressed = ev.changes.filter { it.pressed }
            maxFingers = maxOf(maxFingers, pressed.size)
            end = ev.changes.maxOf { it.uptimeMillis }
            if (pressed.isEmpty()) break
            if (pressed.size >= 2) {
                // Scroll: content follows the fingers, like a laptop touchpad.
                val dy = pressed.map { it.position.y - it.previousPosition.y }.average().toFloat()
                moved += abs(dy)
                scrollRest += -dy / 18.dp.toPx()
                val notches = scrollRest.toInt()
                if (notches != 0) {
                    Remote.scroll(0, notches)
                    scrollRest -= notches
                }
            } else {
                val c = pressed[0]
                val p = c.position
                val dx = p.x - last.x
                val dy = p.y - last.y
                moved += hypot(dx, dy)
                val dt = (c.uptimeMillis - lastTime).coerceAtLeast(1)
                // Hold still, then move: drag (button held down).
                if (!dragging && moved < slop && c.uptimeMillis - start > 380) {
                    dragging = true
                    haptic()
                    Remote.press(0, true)
                }
                if (moved > slop / 2) {
                    val speed = hypot(dx, dy) / dt // px per ms
                    val gain = 1.1f + sqrt(speed).coerceAtMost(2.2f) * 1.4f
                    restX += dx * gain / density
                    restY += dy * gain / density
                    val mx = restX.roundToInt()
                    val my = restY.roundToInt()
                    if (mx != 0 || my != 0) {
                        Remote.move(mx, my)
                        restX -= mx
                        restY -= my
                    }
                }
                last = p
                lastTime = c.uptimeMillis
            }
            ev.changes.forEach { it.consume() }
        }
        val quick = end - start < 260
        when {
            dragging -> Remote.press(0, false)
            moved < slop && maxFingers >= 2 -> { haptic(); Remote.click(1) }
            moved < slop && quick -> { haptic(); Remote.click(0) }
        }
    }
}

@Composable
private fun KeyChip(label: String, onClick: () -> Unit) {
    Box(
        Modifier.clip(RoundedCornerShape(10.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(10.dp)).clickable(onClick = { onClick() }).padding(horizontal = 12.dp, vertical = 9.dp),
    ) { Text(label, color = Text1, fontSize = 12.5.sp, fontWeight = FontWeight.Medium) }
}

@Composable
private fun PadButton(label: String, modifier: Modifier, onClick: () -> Unit) {
    val view = LocalView.current
    Box(
        modifier.fillMaxSize().clip(RoundedCornerShape(16.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(16.dp))
            .clickable { view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY); onClick() }.semantics { contentDescription = "$label click" },
        contentAlignment = Alignment.Center,
    ) { Text(label, color = Muted, fontSize = 13.sp, fontWeight = FontWeight.SemiBold) }
}

/**
 * The phone's keyboard, typing on the PC. A hidden field keeps two spaces in it so
 * Backspace still registers when "empty"; whatever is added is typed on the PC.
 */
@Composable
private fun Typing(onDone: () -> Unit) {
    val pad = "  "
    var value by remember { mutableStateOf(TextFieldValue(pad, TextRange(pad.length))) }
    val focus = remember { FocusRequester() }
    val ime = LocalSoftwareKeyboardController.current
    LaunchedEffect(Unit) {
        focus.requestFocus()
        ime?.show()
    }
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(AmberBg).border(1.dp, Color(0xFF4A3A1A), RoundedCornerShape(14.dp)).padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text("Typing on your PC…", color = Amber, fontSize = 13.sp, modifier = Modifier.weight(1f))
        BasicTextField(
            value = value,
            onValueChange = { v ->
                val old = value.text
                val new = v.text
                when {
                    new.length < old.length && old.startsWith(new) -> repeat(old.length - new.length) { Remote.key("backspace") }
                    new.startsWith(old) && new.length > old.length -> {
                        val added = new.substring(old.length)
                        val parts = added.split('\n')
                        parts.forEachIndexed { i, part ->
                            if (part.isNotEmpty()) Remote.type(part)
                            if (i < parts.size - 1) Remote.key("enter")
                        }
                    }
                    else -> if (new.length > pad.length) Remote.type(new.trim())
                }
                value = TextFieldValue(pad, TextRange(pad.length))
            },
            singleLine = true,
            textStyle = TextStyle(color = Color.Transparent, fontSize = 1.sp),
            cursorBrush = SolidColor(Color.Transparent),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Text, imeAction = ImeAction.Send, autoCorrectEnabled = false),
            keyboardActions = KeyboardActions(onSend = { Remote.key("enter") }),
            modifier = Modifier.size(1.dp).focusRequester(focus).semantics { contentDescription = "Type on your PC" },
        )
        TextButton(onClick = { ime?.hide(); onDone() }) { Text("Done", color = Text1) }
    }
}

// --------------------------------------------------------------------- media

@Composable
private fun MediaTab() {
    Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(22.dp, Alignment.CenterVertically)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(22.dp)) {
            RoundKey(R.drawable.ic_prev, "Previous", 64) { Remote.key("prev_track") }
            RoundKey(R.drawable.ic_play_pause, "Play or pause", 104, primary = true) { Remote.key("play_pause") }
            RoundKey(R.drawable.ic_next, "Next", 64) { Remote.key("next_track") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            RoundKey(R.drawable.ic_vol_down, "Volume down", 60) { Remote.key("volume_down") }
            RoundKey(R.drawable.ic_mute, "Mute", 60) { Remote.key("volume_mute") }
            RoundKey(R.drawable.ic_vol_up, "Volume up", 60) { Remote.key("volume_up") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            KeyChip("Fullscreen (F)") { Remote.combo(0, 'f') }
            KeyChip("Space") { Remote.key("space") }
            KeyChip("F11") { Remote.key("f11") }
        }
        Text("Your phone's volume buttons change the PC's volume while this screen is open.", color = Muted, fontSize = 12.sp, textAlign = TextAlign.Center)
    }
}

@Composable
private fun RoundKey(icon: Int, label: String, sizeDp: Int, primary: Boolean = false, onClick: () -> Unit) {
    val view = LocalView.current
    val press = remember { Animatable(1f) }
    val scope = rememberCoroutineScope()
    Box(
        Modifier.size(sizeDp.dp).graphicsLayer { scaleX = press.value; scaleY = press.value }.clip(CircleShape)
            .background(if (primary) Amber else Card).border(1.dp, if (primary) Amber else Line, CircleShape)
            .clickable {
                view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
                scope.launch { press.snapTo(.9f); press.animateTo(1f, tween(180)) }
                onClick()
            }
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { Image(painterResource(icon), null, Modifier.size((sizeDp * .36f).dp), colorFilter = ColorFilter.tint(if (primary) Ink else Text1)) }
}

// -------------------------------------------------------------------- slides

@Composable
private fun SlidesTab() {
    val view = LocalView.current
    Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            KeyChip("Start (F5)") { Remote.key("f5") }
            KeyChip("From here") { Remote.key("f5", Remote.SHIFT) }
            KeyChip("End (Esc)") { Remote.key("escape") }
            KeyChip("Black (B)") { Remote.combo(0, 'b') }
        }
        Box(
            Modifier.weight(1f).fillMaxWidth().clip(RoundedCornerShape(24.dp)).background(Amber)
                .clickable { view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY); Remote.key("right") }.semantics { contentDescription = "Next slide" },
            contentAlignment = Alignment.Center,
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Image(painterResource(R.drawable.ic_next), null, Modifier.size(48.dp), colorFilter = ColorFilter.tint(Ink))
                Text("Next", color = Ink, fontWeight = FontWeight.Bold, fontSize = 22.sp)
            }
        }
        Box(
            Modifier.height(84.dp).fillMaxWidth().clip(RoundedCornerShape(20.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(20.dp))
                .clickable { view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY); Remote.key("left") }.semantics { contentDescription = "Previous slide" },
            contentAlignment = Alignment.Center,
        ) { Text("Previous", color = Text1, fontWeight = FontWeight.SemiBold, fontSize = 16.sp) }
        Text("Volume buttons work too: up = previous, down = next.", color = Muted, fontSize = 12.sp, modifier = Modifier.align(Alignment.CenterHorizontally))
    }
}

// --------------------------------------------------------------------- power

@Composable
private fun PowerTab(pcName: String) {
    var confirm by remember { mutableStateOf<Int?>(null) }
    Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        PowerRow(R.drawable.ic_lock, "Lock", "Show the sign-in screen") { Remote.power(1) }
        PowerRow(R.drawable.ic_moon, "Sleep", "Saves battery; wake it with a key") { confirm = 2 }
        PowerRow(R.drawable.ic_power, "Shut down", "Turns $pcName off") { confirm = 3 }
    }
    confirm?.let { a ->
        AlertDialog(
            onDismissRequest = { confirm = null },
            title = { Text(if (a == 3) "Shut down $pcName?" else "Put $pcName to sleep?") },
            text = { Text(if (a == 3) "Anything unsaved on the PC may be lost." else "Beam on the PC stops until it wakes up.") },
            confirmButton = { TextButton(onClick = { Remote.power(a); confirm = null }) { Text(if (a == 3) "Shut down" else "Sleep", color = Bad) } },
            dismissButton = { TextButton(onClick = { confirm = null }) { Text("Cancel") } },
            containerColor = Card,
        )
    }
}

@Composable
private fun PowerRow(icon: Int, title: String, sub: String, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(18.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(18.dp)).clickable(onClick = onClick).padding(18.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(44.dp).clip(RoundedCornerShape(12.dp)).background(AmberBg), contentAlignment = Alignment.Center) {
            Image(painterResource(icon), null, Modifier.size(22.dp), colorFilter = ColorFilter.tint(Amber))
        }
        Spacer(Modifier.width(14.dp))
        Column {
            Text(title, color = Text1, fontWeight = FontWeight.SemiBold, fontSize = 16.sp)
            Text(sub, color = Muted, fontSize = 12.5.sp)
        }
    }
}
