package app.beam.android

import android.content.ActivityNotFoundException
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.BlurredEdgeTreatment
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

private val Dots = listOf(Color(0xFFFFB020), Color(0xFFFFC857), Color(0xFFFFE3A3), Color(0xFFE08A00))
private val Glint = Color(0xFFFFE3A3)

/**
 * The capsule's light: one amber comet orbiting the edge with a fading tail. While
 * Beam is working, a second comet joins (drawn by [busy]) and both speed up.
 */
private fun comet(busy: Boolean): Brush {
    val t = Color.Transparent
    return if (!busy) {
        Brush.sweepGradient(0f to t, .62f to t, .70f to Amber.copy(alpha = .08f), .88f to Amber.copy(alpha = .55f), .96f to Glint, .97f to Amber, .975f to t, 1f to t)
    } else {
        Brush.sweepGradient(
            0f to t, .30f to t, .44f to Amber.copy(alpha = .5f), .48f to Glint, .485f to t,
            .80f to t, .94f to Amber.copy(alpha = .5f), .98f to Glint, .985f to t, 1f to t,
        )
    }
}
private val InputBg = Color(0xFF101318)
private val CardGradient = Brush.linearGradient(listOf(Color(0xFF2B3A5C), Color(0xFF6B3B5A), Color(0xFFC2643B)), Offset(0f, 0f), Offset(300f, 500f))
private val Stash = CubicBezierEasing(.6f, 0f, .4f, 1f)

/**
 * The Grab tab. [laptop] is the paired PC to use for "Download on: Laptop", if any.
 * [incoming] is a link shared into Beam from another app.
 */
@Composable
fun GrabScreen(laptop: Device?, incoming: String?, onIncomingTaken: () -> Unit, onBeam: (String, Uri) -> Unit, onBack: () -> Unit) {
    val context = LocalContext.current
    val g by Grab.ui.collectAsState()
    val recent by Grab.recent.collectAsState()
    var clipLink by remember { mutableStateOf<Pair<String, String>?>(null) }

    LaunchedEffect(Unit) { Grab.attach(context) }
    LaunchedEffect(incoming) {
        if (incoming != null) {
            Grab.start(context, incoming)
            onIncomingTaken()
        }
    }
    // Android only lets an app read the clipboard while it's in front: look once the tab is showing.
    LaunchedEffect(g.stage == GStage.Idle) {
        if (g.stage == GStage.Idle) {
            delay(350)
            clipLink = readClipboardLink(context)
        }
    }

    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        ScreenTop("Grab", onBack) { WhereSwitch(g.where, laptop != null) { Grab.setWhere(it) } }

        Capsule(g, onPaste = {
            val clip = readClipboardLink(context)?.first ?: readClipboardText(context)
            if (clip.isNullOrBlank()) Grab.start(context, "") else Grab.start(context, clip)
        }, onSubmit = { Grab.start(context, it) })

        SiteChips(g.site, g.stage)

        Box(Modifier.fillMaxWidth().heightIn(min = 300.dp), contentAlignment = Alignment.TopCenter) {
            when (g.stage) {
                GStage.Idle, GStage.Reading -> IdleHint(g, clipLink, laptop) { Grab.start(context, it) }
                GStage.Scanning, GStage.Preview, GStage.Downloading, GStage.Stashing -> Work(g, laptop) { Grab.grab(context, laptop?.id) }
                GStage.Done -> Done(g, laptop, onOpen = { open(context, g.savedUri, g.savedName) }, onBeam = { id, uri -> onBeam(id, uri) })
                GStage.Error -> Failed(g.message ?: "That didn't work.")
            }
        }

        GalleryChip(bump = g.stage == GStage.Done, audio = g.quality == "audio")

        Text("Recent grabs", fontWeight = FontWeight.SemiBold, fontSize = 14.sp, color = Text1)
        if (recent.isEmpty()) {
            Text("Videos you grab show up here, and in your Gallery under Beam.", color = Muted, fontSize = 13.sp)
        }
        recent.take(10).forEach { r -> RecentRow(r) { open(context, r.uri, r.name) } }
        Spacer(Modifier.height(8.dp))
    }
}

// ------------------------------------------------------------------ pieces

@Composable
private fun WhereSwitch(where: String, hasLaptop: Boolean, onPick: (String) -> Unit) {
    Row(
        Modifier.clip(RoundedCornerShape(11.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(11.dp)).padding(3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        listOf("phone" to "This phone", "laptop" to "Laptop").forEach { (key, label) ->
            val on = where == key
            val enabled = key == "phone" || hasLaptop
            Box(
                Modifier.clip(RoundedCornerShape(8.dp)).background(if (on) Amber else Color.Transparent)
                    .clickable(enabled = enabled) { onPick(key) }.padding(horizontal = 12.dp, vertical = 10.dp)
                    .semantics { contentDescription = "Download on $label" },
            ) {
                Text(label, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold, color = if (on) Ink else if (enabled) Muted else Color(0xFF5E6672))
            }
        }
    }
}

@Composable
private fun Capsule(g: GrabUi, onPaste: () -> Unit, onSubmit: (String) -> Unit) {
    val mode = when (g.stage) {
        GStage.Idle, GStage.Error -> "idle"
        GStage.Reading, GStage.Scanning -> "busy"
        else -> "calm"
    }
    var text by remember { mutableStateOf("") }
    LaunchedEffect(g.stage) { if (g.stage == GStage.Idle) text = "" }
    val shake = remember { Animatable(0f) }
    LaunchedEffect(g.stage, g.message) {
        if (g.stage == GStage.Error) for (x in listOf(-7f, 7f, -6f, 6f, -3f, 0f)) shake.animateTo(x, tween(45))
    }
    val density = LocalDensity.current

    key(mode) {
        val inf = rememberInfiniteTransition(label = "capsule")
        val angle by inf.animateFloat(0f, 360f, infiniteRepeatable(tween(if (mode == "busy") 1100 else 4200, easing = LinearEasing)), label = "angle")
        val breathe by inf.animateFloat(.4f, .65f, infiniteRepeatable(tween(1600), RepeatMode.Reverse), label = "breathe")
        val light = comet(mode == "busy")
        Box(Modifier.fillMaxWidth().height(72.dp).graphicsLayer { translationX = with(density) { shake.value.dp.toPx() } }) {
            if (mode != "calm") {
                Box(
                    Modifier.fillMaxSize().graphicsLayer { alpha = breathe }.blur(16.dp, BlurredEdgeTreatment.Unbounded)
                        .clip(RoundedCornerShape(26.dp)).drawBehind { rotate(angle) { drawCircle(light, radius = size.maxDimension) } },
                )
            }
            Box(
                Modifier.fillMaxSize().padding(6.dp).clip(RoundedCornerShape(20.dp))
                    .drawBehind {
                        drawRect(if (mode == "calm") Line2 else Color(0xFF2A2F38))
                        if (mode != "calm") rotate(angle) { drawCircle(light, radius = size.maxDimension) }
                    }
                    .padding(if (mode == "calm") 1.dp else 2.dp).clip(RoundedCornerShape(18.dp)).background(InputBg),
            ) {
                Row(Modifier.fillMaxSize().padding(start = 16.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Image(painterResource(R.drawable.ic_link), contentDescription = null, modifier = Modifier.size(18.dp))
                    if (mode == "idle") {
                        Box(Modifier.weight(1f)) {
                            if (text.isEmpty()) Text("Paste a video link", color = Color(0xFF8A929E), fontSize = 15.sp)
                            BasicTextField(
                                value = text, onValueChange = { text = it }, singleLine = true,
                                textStyle = TextStyle(color = Text1, fontSize = 15.sp), cursorBrush = SolidColor(Amber),
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
                                keyboardActions = KeyboardActions(onGo = { onSubmit(text) }),
                                modifier = Modifier.fillMaxWidth().semantics { contentDescription = "Video link" },
                            )
                        }
                        Button(
                            onClick = { if (text.isNotBlank()) onSubmit(text) else onPaste() },
                            shape = RoundedCornerShape(12.dp), contentPadding = androidx.compose.foundation.layout.PaddingValues(horizontal = 16.dp),
                            modifier = Modifier.height(44.dp),
                        ) { Text(if (text.isNotBlank()) "Go" else "Paste", fontWeight = FontWeight.Bold) }
                    } else {
                        TypedLink(g.link, Modifier.weight(1f))
                    }
                }
            }
        }
    }
}

/** The link types itself in, with a blinking amber cursor. */
@Composable
private fun TypedLink(link: String, modifier: Modifier) {
    val shown = link.removePrefix("https://").removePrefix("http://").removePrefix("www.")
    var n by remember(link) { mutableIntStateOf(0) }
    LaunchedEffect(link) {
        val step = (750L / shown.length.coerceAtLeast(1)).coerceAtLeast(8L)
        for (i in 1..shown.length) {
            n = i
            delay(step)
        }
    }
    val blink by rememberInfiniteTransition(label = "caret").animateFloat(1f, 0f, infiniteRepeatable(tween(400), RepeatMode.Reverse), label = "blink")
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        Text(shown.take(n), color = Text1, fontSize = 12.sp, fontFamily = FontFamily.Monospace, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        Box(Modifier.padding(start = 2.dp).size(2.dp, 16.dp).graphicsLayer { alpha = if (blink > .5f) 1f else 0f }.background(Amber))
    }
}

@Composable
private fun SiteChips(site: String?, stage: GStage) {
    val picked = site != null && stage != GStage.Idle && stage != GStage.Reading && stage != GStage.Error
    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Grab.SITE_NAMES.forEach { (key, label) ->
            val lit = picked && key == site
            val pop = remember { Animatable(1f) }
            LaunchedEffect(lit) {
                if (lit) {
                    pop.snapTo(.5f)
                    pop.animateTo(1f, spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessMediumLow))
                }
            }
            Box(
                Modifier.graphicsLayer { scaleX = pop.value; scaleY = pop.value }.clip(RoundedCornerShape(9.dp))
                    .background(if (lit) Amber else Card).border(1.dp, if (lit) Amber else Line, RoundedCornerShape(9.dp))
                    .padding(horizontal = 11.dp, vertical = 6.dp),
            ) {
                Text(label, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = if (lit) Ink else if (picked) Color(0xFF5E6672) else Color(0xFFC9CED6))
            }
        }
    }
}

@Composable
private fun IdleHint(g: GrabUi, clip: Pair<String, String>?, laptop: Device?, onUseClip: (String) -> Unit) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (clip != null) {
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(16.dp))
                    .clickable { onUseClip(clip.first) }.padding(14.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(Modifier.size(40.dp).clip(RoundedCornerShape(12.dp)).background(Color(0xFF2A1F12)), contentAlignment = Alignment.Center) {
                    Image(painterResource(R.drawable.ic_clipboard), contentDescription = null, modifier = Modifier.size(20.dp))
                }
                Column(Modifier.weight(1f)) {
                    Text("You copied ${articleFor(Grab.SITE_NAMES[clip.second] ?: "a")} ${Grab.SITE_NAMES[clip.second] ?: ""} link", fontWeight = FontWeight.SemiBold, fontSize = 13.5.sp, color = Text1)
                    Text("Tap to grab the video", fontSize = 12.sp, color = Muted)
                }
            }
        } else {
            Column(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(16.dp)).padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text("In Instagram, TikTok, X, Threads or Facebook, tap Share → Copy link, then Paste here. Or share the post straight to Beam.", fontSize = 13.sp, color = Text1)
            }
        }
        Text(
            g.note ?: if (g.where == "laptop") "${laptop?.name ?: "Your laptop"} will download it and Beam it to this phone." else "Public videos only. Save what you're allowed to keep.",
            fontSize = 12.sp, color = Muted,
        )
    }
}

private fun articleFor(word: String) = if (word.firstOrNull()?.lowercaseChar() in listOf('a', 'e', 'i', 'o', 'u') || word == "X") "an" else "a"

@OptIn(ExperimentalFoundationApi::class)
/** Particles gather into the card, the card is revealed, the ring charges, then it dives into the Gallery. */
@Composable
private fun Work(g: GrabUi, laptop: Device?, onGrab: () -> Unit) {
    val stash = remember(g.link) { Animatable(0f) }
    LaunchedEffect(g.stage) { if (g.stage == GStage.Stashing) stash.animateTo(1f, tween(800, easing = Stash)) }
    val density = LocalDensity.current

    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Box(Modifier.padding(top = 4.dp).size(156.dp, 212.dp), contentAlignment = Alignment.Center) {
            if (g.stage == GStage.Stashing) Trail()
            Box(
                Modifier.size(126.dp, 180.dp).graphicsLayer {
                    val t = stash.value
                    val lift = with(density) { 14.dp.toPx() }
                    val drop = with(density) { 280.dp.toPx() }
                    translationY = if (t < .3f) -lift * (t / .3f) else -lift + (drop + lift) * ((t - .3f) / .7f)
                    val s = if (t < .3f) 1f + .04f * (t / .3f) else 1.04f - .92f * ((t - .3f) / .7f)
                    scaleX = s; scaleY = s
                    rotationZ = -8f * t
                    alpha = if (t < .7f) 1f else 1f - (t - .7f) / .3f
                },
            ) {
                CardFace(g)
            }
            if (g.stage == GStage.Downloading) ChargeRing(g.fraction)
        }
        val title = when (g.stage) {
            GStage.Scanning -> "Finding the video…"
            else -> g.title
        }
        Text(title, fontWeight = FontWeight.Bold, fontSize = 16.sp, color = Text1, textAlign = TextAlign.Center, maxLines = 2, overflow = TextOverflow.Ellipsis)
        val sub = listOfNotNull(g.uploader, Grab.SITE_NAMES[g.site], if (g.stage == GStage.Preview) qualityLine(g) else null, if (g.stage == GStage.Downloading) g.note else null).joinToString(" · ")
        if (sub.isNotEmpty()) Text(sub, fontSize = 12.5.sp, color = Muted, textAlign = TextAlign.Center)
        if (g.stage == GStage.Preview) {
            if (g.note != null) Text(g.note, fontSize = 12.sp, color = Amber, textAlign = TextAlign.Center)
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                listOf("hd" to "1080p", "sd" to "720p", "audio" to "Audio").forEach { (q, label) ->
                    val on = g.quality == q
                    OutlinedButton(
                        onClick = { Grab.setQuality(q) }, shape = RoundedCornerShape(10.dp),
                        border = androidx.compose.foundation.BorderStroke(1.dp, if (on) Amber else Line2),
                        colors = ButtonDefaults.outlinedButtonColors(containerColor = if (on) Color(0xFF2A1F12) else Color.Transparent),
                        contentPadding = androidx.compose.foundation.layout.PaddingValues(horizontal = 12.dp), modifier = Modifier.height(38.dp),
                    ) { Text(label, color = if (on) Amber else Color(0xFFC9CED6), fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold) }
                }
            }
            val pop = remember { Animatable(.6f) }
            val seen = remember { BringIntoViewRequester() }
            LaunchedEffect(Unit) {
                launch { pop.animateTo(1f, spring(dampingRatio = Spring.DampingRatioMediumBouncy)) }
                delay(60)
                seen.bringIntoView() // small phones: scroll so the button is on screen
            }
            Button(
                onClick = onGrab, shape = RoundedCornerShape(18.dp),
                modifier = Modifier.fillMaxWidth().height(54.dp).bringIntoViewRequester(seen).graphicsLayer { scaleX = pop.value; scaleY = pop.value },
            ) {
                Image(painterResource(R.drawable.ic_grab), contentDescription = null, modifier = Modifier.size(20.dp))
                Spacer(Modifier.width(10.dp))
                Text(if (g.where == "laptop") "Grab on ${laptop?.name ?: "laptop"}" else "Grab it", fontWeight = FontWeight.Bold, fontSize = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        if (g.stage == GStage.Downloading && g.where == "phone") {
            TextButton(onClick = { Grab.cancel() }) { Text("Cancel", color = Muted) }
        }
    }
}

private fun qualityLine(g: GrabUi): String {
    val label = mapOf("hd" to "Best up to 1080p", "sd" to "720p, smaller", "audio" to "Audio only")[g.quality] ?: ""
    val s = g.sizes[g.quality]
    return if (s != null) "$label · about ${humanSize(s)}" else label
}

@Composable
private fun CardFace(g: GrabUi) {
    val revealed = g.stage != GStage.Scanning
    val reveal = remember(g.link) { Animatable(0f) }
    LaunchedEffect(revealed) { if (revealed) reveal.animateTo(1f, tween(600, easing = FastOutSlowInEasing)) }
    Box(Modifier.fillMaxSize()) {
        // dashed frame + particles while looking the video up
        Particles(gathering = g.stage == GStage.Scanning, key = g.link)
        if (revealed) {
            Box(
                Modifier.fillMaxSize().drawWithContent { clipRect(bottom = size.height * reveal.value) { this@drawWithContent.drawContent() } }
                    .clip(RoundedCornerShape(18.dp)).background(CardGradient),
            ) {
                g.thumb?.let { Image(it, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize()) }
                if (g.stage != GStage.Downloading) {
                    Box(Modifier.align(Alignment.Center).size(48.dp).clip(CircleShape).background(Color(0x8C0B0D10)), contentAlignment = Alignment.Center) {
                        Image(painterResource(R.drawable.ic_play), contentDescription = null, modifier = Modifier.size(20.dp))
                    }
                }
                g.duration?.let { d ->
                    Text(
                        "${(d / 60).toInt()}:${(d % 60).toInt().toString().padStart(2, '0')}",
                        color = Text1, fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.align(Alignment.BottomStart).padding(8.dp).clip(RoundedCornerShape(6.dp)).background(Color(0xBF0B0D10)).padding(horizontal = 7.dp, vertical = 2.dp),
                    )
                }
                if (g.stage == GStage.Downloading) {
                    Column(Modifier.fillMaxSize().background(Color(0x990B0D10)), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                        Text(if (g.total > 0 || g.fraction > 0f) "${(g.fraction * 100).toInt()}%" else "…", fontSize = 32.sp, fontWeight = FontWeight.Bold, color = Text1)
                        if (g.speed > 0) Text("${humanSize(g.speed)}/s", fontSize = 12.sp, color = Color(0xFFC9CED6))
                        if (g.phase == "transfer") Text("Beaming over", fontSize = 11.5.sp, color = Amber)
                    }
                }
            }
        }
    }
}

/** 24 dots fly in from all around and settle into the card's shape, then dissolve. */
@Composable
private fun Particles(gathering: Boolean, key: String) {
    val timeline = remember(key) { Animatable(0f) }
    val dissolve = remember(key) { Animatable(0f) }
    LaunchedEffect(key) { timeline.animateTo(1f, tween(900 + 24 * 25, easing = LinearEasing)) }
    LaunchedEffect(gathering) { if (!gathering) dissolve.animateTo(1f, tween(400)) }
    val inf = rememberInfiniteTransition(label = "scan")
    val scan by inf.animateFloat(0f, 1f, infiniteRepeatable(tween(1100, easing = FastOutSlowInEasing)), label = "scan")
    val drift by inf.animateFloat(0f, 6.283f, infiniteRepeatable(tween(1600, easing = LinearEasing)), label = "drift")
    if (dissolve.value >= 1f) return
    Canvas(Modifier.fillMaxSize()) {
        val dash = androidx.compose.ui.graphics.PathEffect.dashPathEffect(floatArrayOf(10f, 8f))
        drawRoundRect(Line2, cornerRadius = CornerRadius(18.dp.toPx()), style = Stroke(1.dp.toPx(), pathEffect = dash), alpha = 1f - dissolve.value)
        val total = 900f + 24 * 25f
        val dot = 9.dp.toPx()
        for (i in 0 until 24) {
            val col = i % 4
            val row = i / 4
            val tx = 12.dp.toPx() + col * 30.dp.toPx()
            val ty = 12.dp.toPx() + row * 28.dp.toPx()
            val a = i * 2.39996f
            val r = (150 + (i % 5) * 26).dp.toPx()
            val p = ((timeline.value * total - i * 25f) / 900f).coerceIn(0f, 1f)
            val e = 1f - (1f - p) * (1f - p) * (1f - p)
            val wobble = if (p >= 1f) sin(drift + i) * 1.5.dp.toPx() else 0f
            val x = tx + cos(a) * r * (1f - e)
            val y = ty + sin(a) * r * (1f - e) + wobble
            val s = (.3f + .7f * e) * (1f + .7f * dissolve.value)
            val alpha = min(1f, p * 3f) * (1f - dissolve.value)
            drawRoundRect(Dots[i % 4], topLeft = Offset(x - dot * (s - 1) / 2, y - dot * (s - 1) / 2), size = Size(dot * s, dot * s), cornerRadius = CornerRadius(3.dp.toPx()), alpha = alpha)
        }
        if (gathering) {
            val y = size.height * scan
            drawRect(
                Brush.horizontalGradient(listOf(Color(0x00FFB020), Color(0xFFFFB020), Glint, Color(0x00FFB020))),
                topLeft = Offset(6.dp.toPx(), y), size = Size(size.width - 12.dp.toPx(), 3.dp.toPx()),
                alpha = if (scan < .15f) scan / .15f else if (scan > .85f) (1f - scan) / .15f else 1f,
            )
        }
    }
}

/** The amber-to-violet ring that charges around the card as the video downloads. */
@Composable
private fun ChargeRing(fraction: Float) {
    val shown = remember { Animatable(0f) }
    LaunchedEffect(fraction) { shown.animateTo(fraction, tween(150, easing = LinearEasing)) }
    Canvas(Modifier.size(156.dp, 212.dp)) {
        val w = 5.dp.toPx()
        val path = Path().apply { addRoundRect(RoundRect(w / 2, w / 2, size.width - w / 2, size.height - w / 2, CornerRadius(26.dp.toPx()))) }
        drawPath(path, Color(0xFF1F242C), style = Stroke(w))
        val measure = PathMeasure()
        measure.setPath(path, false)
        val seg = Path()
        measure.getSegment(0f, measure.length * shown.value, seg, true)
        drawPath(seg, Brush.linearGradient(listOf(Color(0xFFE08A00), Color(0xFFFFB020), Glint), Offset.Zero, Offset(size.width, size.height)), style = Stroke(w, cap = StrokeCap.Round))
    }
}

@Composable
private fun Trail() {
    val t = remember { Animatable(0f) }
    LaunchedEffect(Unit) { t.animateTo(1f, tween(700, delayMillis = 100)) }
    Box(
        Modifier.padding(top = 100.dp).size(4.dp, 210.dp).graphicsLayer {
            transformOrigin = androidx.compose.ui.graphics.TransformOrigin(.5f, 0f)
            scaleY = t.value
            alpha = if (t.value < .3f) t.value / .3f else 1f - (t.value - .3f) / .7f
        }.clip(RoundedCornerShape(2.dp)).background(Brush.verticalGradient(listOf(Color(0x00FFB020), Color(0xFFFFB020), Glint))),
    )
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Done(g: GrabUi, laptop: Device?, onOpen: () -> Unit, onBeam: (String, Uri) -> Unit) {
    val pop = remember { Animatable(.4f) }
    val sparks = remember { Animatable(0f) }
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    LaunchedEffect(Unit) {
        scope.launch { sparks.animateTo(1f, tween(700, easing = FastOutSlowInEasing)) }
        pop.animateTo(1f, spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessMediumLow))
    }
    val fromLaptop = g.where == "laptop"
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Box(Modifier.size(140.dp), contentAlignment = Alignment.Center) {
            Canvas(Modifier.fillMaxSize()) {
                val c = center
                for (i in 0 until 10) {
                    val p = sparks.value
                    rotate(i * 36f, c) {
                        drawRoundRect(
                            Dots[i % 4], topLeft = Offset(c.x - 2.dp.toPx(), c.y - (36 + 62 * p).dp.toPx()),
                            size = Size(4.dp.toPx(), (16 * (.4f + .6f * p)).dp.toPx()), cornerRadius = CornerRadius(2.dp.toPx()), alpha = 1f - p,
                        )
                    }
                }
            }
            Box(
                Modifier.size(72.dp).graphicsLayer { scaleX = pop.value; scaleY = pop.value }.clip(CircleShape).background(Ok),
                contentAlignment = Alignment.Center,
            ) { Image(painterResource(R.drawable.ic_check), contentDescription = null, modifier = Modifier.size(34.dp)) }
        }
        Text(
            if (g.quality == "audio") "Saved to Music › Beam" else "Saved to your Gallery",
            fontWeight = FontWeight.Bold, fontSize = 19.sp, color = Text1,
        )
        Text(
            listOfNotNull(g.savedName, if (g.savedSize > 0) humanSize(g.savedSize) else null, if (fromLaptop) "grabbed by ${laptop?.name ?: "your laptop"}, which kept a copy" else null).joinToString(" · "),
            fontSize = 12.5.sp, color = Muted, textAlign = TextAlign.Center,
        )
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = onOpen, modifier = Modifier.weight(1f).height(52.dp), shape = RoundedCornerShape(16.dp), border = androidx.compose.foundation.BorderStroke(1.dp, Line2)) {
                Text("Watch", color = Text1, fontWeight = FontWeight.SemiBold)
            }
            val uri = g.savedUri
            val canBeam = !fromLaptop && laptop != null && uri != null && uri.startsWith("content://")
            Button(
                onClick = { if (canBeam) onBeam(laptop!!.id, Uri.parse(uri)) }, enabled = canBeam,
                modifier = Modifier.weight(1.4f).height(52.dp), shape = RoundedCornerShape(16.dp),
            ) { Text(if (fromLaptop) "On laptop too" else "Beam to laptop", fontWeight = FontWeight.Bold, maxLines = 1) }
        }
        val seen = remember { BringIntoViewRequester() }
        LaunchedEffect(Unit) { delay(400); seen.bringIntoView() }
        TextButton(onClick = { Grab.reset() }, modifier = Modifier.bringIntoViewRequester(seen)) { Text("Grab another", color = Amber) }
    }
}

@Composable
private fun Failed(message: String) {
    Column(Modifier.fillMaxWidth().padding(top = 26.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            message, color = Color(0xFFFFD2CC), fontSize = 13.5.sp, textAlign = TextAlign.Center,
            modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Color(0xFF2A1414)).border(1.dp, Color(0xFF5A2A2A), RoundedCornerShape(14.dp)).padding(14.dp),
        )
        TextButton(onClick = { Grab.reset() }) { Text("Try another link", color = Amber) }
    }
}

@Composable
private fun GalleryChip(bump: Boolean, audio: Boolean) {
    val scale = remember { Animatable(1f) }
    LaunchedEffect(bump) {
        if (bump) {
            scale.animateTo(1.15f, tween(180))
            scale.animateTo(1f, spring(dampingRatio = Spring.DampingRatioMediumBouncy))
        }
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
        Row(
            Modifier.graphicsLayer { scaleX = scale.value; scaleY = scale.value }.clip(RoundedCornerShape(14.dp)).background(Card)
                .border(1.dp, if (bump) Amber else Line, RoundedCornerShape(14.dp)).padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Image(painterResource(R.drawable.ic_gallery), contentDescription = null, modifier = Modifier.size(18.dp))
            Text(if (audio) "Music · Beam" else "Gallery · Beam", fontSize = 13.sp, color = if (bump) Amber else Color(0xFFC9CED6))
        }
    }
}

@Composable
private fun RecentRow(r: GrabbedItem, onOpen: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(16.dp))
            .clickable(onClick = onOpen).padding(10.dp).semantics { contentDescription = "Open ${r.name}" },
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(Modifier.size(44.dp, 60.dp).clip(RoundedCornerShape(10.dp)).background(CardGradient))
        Column(Modifier.weight(1f)) {
            Text(r.name, color = Text1, fontWeight = FontWeight.SemiBold, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(
                listOfNotNull(humanSize(r.size), Grab.SITE_NAMES[r.site], r.via?.let { "via $it" }).joinToString(" · "),
                color = Muted, fontSize = 12.sp, maxLines = 1,
            )
        }
    }
}

// ------------------------------------------------------------------ helpers

private fun readClipboardText(context: Context): String? = try {
    val cm = context.getSystemService(ClipboardManager::class.java)
    cm?.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(context)?.toString()
} catch (_: Exception) {
    null
}

/** The supported link on the clipboard, with its site, or null. */
private fun readClipboardLink(context: Context): Pair<String, String>? {
    val text = readClipboardText(context) ?: return null
    val o = BeamCore.grabLink(text)?.let { JSONObject(it) } ?: return null
    return o.getString("link") to o.getString("site")
}

private fun open(context: Context, uri: String?, name: String?) {
    if (uri == null) return
    val u = if (uri.startsWith("content://")) Uri.parse(uri) else Uri.fromFile(java.io.File(uri))
    val type = context.contentResolver.getType(u) ?: Beam.mimeOf(name ?: uri)
    try {
        context.startActivity(Intent.createChooser(Intent(Intent.ACTION_VIEW).setDataAndType(u, type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION), name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (_: ActivityNotFoundException) {
    } catch (_: SecurityException) {
    }
}
