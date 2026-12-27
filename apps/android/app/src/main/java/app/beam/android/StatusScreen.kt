package app.beam.android

import android.app.Activity
import android.widget.VideoView
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import kotlinx.coroutines.launch

/** Save WhatsApp statuses: one-time folder access, then a grid, a viewer, Save / Repost / Share / Send. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun StatusScreen(state: BeamState, onBack: () -> Unit, say: (String?) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var sourceKey by rememberSaveable { mutableStateOf("whatsapp") }
    val source = Status.SOURCES.first { it.key == sourceKey }
    var tick by remember { mutableIntStateOf(0) }  // bump to re-read the folder
    var granted by remember(sourceKey, tick) { mutableStateOf(Status.granted(context, source) != null) }
    var filter by rememberSaveable { mutableStateOf("all") }
    var selected by remember { mutableStateOf(setOf<String>()) }
    var viewing by remember { mutableStateOf<Int?>(null) }
    val savedNames by Status.saved.collectAsState()

    LaunchedEffect(Unit) { Status.load(context) }
    // Statuses come and go: look again each time Beam comes back to the front.
    val owner = androidx.compose.ui.platform.LocalLifecycleOwner.current
    DisposableEffect(owner) {
        val obs = LifecycleEventObserver { _, e -> if (e == Lifecycle.Event.ON_RESUME) tick++ }
        owner.lifecycle.addObserver(obs)
        onDispose { owner.lifecycle.removeObserver(obs) }
    }
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
        val tree = r.data?.data
        if (r.resultCode == Activity.RESULT_OK && tree != null) {
            say(Status.accept(context, source, tree))
            tick++
        }
    }
    val statuses by produceState(emptyList<Status.Item>(), sourceKey, tick, granted) { value = if (granted) Status.list(context, source) else emptyList() }
    val savedList by produceState(emptyList<Status.Item>(), tick, savedNames) { value = Status.savedItems(context) }
    val shown = when (filter) {
        "photos" -> statuses.filter { !it.video }
        "videos" -> statuses.filter { it.video }
        "saved" -> savedList
        else -> statuses
    }

    BackHandler(enabled = viewing != null || selected.isNotEmpty()) {
        if (viewing != null) viewing = null else selected = emptySet()
    }

    Box(Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize().padding(horizontal = 16.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (selected.isEmpty()) {
                ScreenTop("Status", onBack) {
                    val both = Status.SOURCES.count { Status.installed(context, it) || Status.granted(context, it) != null } > 1
                    if (both) SourceSwitch(sourceKey) { sourceKey = it; selected = emptySet() }
                }
            } else {
                SelectionBar(selected.size, onCancel = { selected = emptySet() }) {
                    val items = shown.filter { it.uri.toString() in selected }
                    scope.launch { say(Status.save(context, items)); selected = emptySet() }
                }
            }
            if (!granted && filter != "saved") {
                Intro(source, installed = Status.installed(context, source)) { pick.launch(Status.pickIntent(source)) }
                if (savedNames.isNotEmpty()) Chip("Saved", false) { filter = "saved" }
                return@Column
            }
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Chip("All ${statuses.size}", filter == "all") { filter = "all" }
                Chip("Photos", filter == "photos") { filter = "photos" }
                Chip("Videos", filter == "videos") { filter = "videos" }
                Chip("Saved", filter == "saved") { filter = "saved" }
            }
            if (shown.isEmpty()) {
                Empty(filter, source.label)
            } else {
                LazyVerticalGrid(
                    columns = GridCells.Fixed(3), modifier = Modifier.weight(1f),
                    horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp),
                    contentPadding = PaddingValues(bottom = 12.dp),
                ) {
                    items(shown, key = { it.uri.toString() }) { item ->
                        val key = item.uri.toString()
                        Tile(
                            item, chosen = key in selected, saved = filter != "saved" && item.name in savedNames,
                            onTap = {
                                if (selected.isNotEmpty()) selected = if (key in selected) selected - key else selected + key
                                else viewing = shown.indexOf(item)
                            },
                            onHold = { if (filter != "saved") selected = selected + key },
                        )
                    }
                }
                Text(
                    if (filter == "saved") "In your Gallery under Pictures › Beam Status and Movies › Beam Status."
                    else "Statuses disappear from WhatsApp after 24 hours. Hold one to pick several.",
                    color = Color(0xFF5E6672), fontSize = 11.5.sp, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth(),
                )
            }
        }

        AnimatedVisibility(visible = viewing != null, enter = fadeIn(tween(180)), exit = fadeOut(tween(150))) {
            val start = viewing ?: 0
            if (shown.isNotEmpty()) {
                Viewer(
                    items = shown, start = start.coerceIn(0, shown.size - 1), savedNames = if (filter == "saved") shown.map { it.name }.toSet() else savedNames,
                    pc = state.connected,
                    onClose = { viewing = null },
                    onSave = { item -> scope.launch { say(Status.save(context, listOf(item))) } },
                    onRepost = { item -> Status.share(context, item, source.pkg) },
                    onShare = { item -> Status.share(context, item) },
                    onSend = { item, pc -> say(Beam.send(context, pc.id, listOf(item.uri)) ?: "Sending to ${pc.name}…") },
                )
            }
        }
    }
}

// ----------------------------------------------------------------- pieces

/** Before access: what this does, the two taps Android will ask for, and the button. */
@Composable
private fun Intro(source: Status.Source, installed: Boolean, onAllow: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(22.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(22.dp)).padding(20.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        StatusRing(Modifier.size(120.dp))
        Text("Save ${source.label} statuses", fontWeight = FontWeight.Bold, fontSize = 19.sp, color = Text1)
        Text(
            "Watch statuses in ${source.label} first, then they show up here to save, repost, or send to your computer.",
            color = Muted, fontSize = 13.sp, textAlign = TextAlign.Center,
        )
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Step(1, "Tap Allow access below. Android opens ${source.label}'s status folder.")
            Step(2, "Tap \"Use this folder\", then \"Allow\". You only do this once.")
        }
        if (!installed) Text("${source.label} doesn't seem to be on this phone.", color = Amber, fontSize = 12.sp)
        Button(onClick = onAllow, shape = RoundedCornerShape(16.dp), modifier = Modifier.fillMaxWidth().height(52.dp)) {
            Text("Allow access", fontWeight = FontWeight.Bold, fontSize = 15.sp)
        }
        Text("Beam only reads statuses you've already watched. Nothing leaves your phone unless you send it.", color = Color(0xFF5E6672), fontSize = 11.5.sp, textAlign = TextAlign.Center)
    }
}

@Composable
private fun Step(n: Int, text: String) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(24.dp).clip(CircleShape).background(AmberBg).border(1.dp, Color(0xFF4A3A1A), CircleShape), contentAlignment = Alignment.Center) {
            Text("$n", color = Amber, fontSize = 12.sp, fontWeight = FontWeight.Bold)
        }
        Spacer(Modifier.width(10.dp))
        Text(text, color = Text1, fontSize = 13.sp)
    }
}

/** The status ring: segments around a circle, slowly turning, one lighting up after another. */
@Composable
fun StatusRing(modifier: Modifier, segments: Int = 6) {
    val inf = rememberInfiniteTransition(label = "ring")
    val turn by inf.animateFloat(0f, 360f, infiniteRepeatable(tween(14000, easing = LinearEasing)), label = "turn")
    val lit by inf.animateFloat(0f, segments.toFloat(), infiniteRepeatable(tween(segments * 600, easing = LinearEasing)), label = "lit")
    Box(modifier, contentAlignment = Alignment.Center) {
        Canvas(Modifier.fillMaxSize()) {
            val stroke = size.minDimension * .06f
            val gap = 14f
            val sweep = 360f / segments - gap
            for (i in 0 until segments) {
                val on = i <= lit.toInt()
                drawArc(
                    if (on) Brush.sweepGradient(listOf(Amber, Color(0xFFFFE3A3), Amber)) else Brush.linearGradient(listOf(Color(0xFF2E333D), Color(0xFF2E333D))),
                    startAngle = turn + i * (sweep + gap) - 90f, sweepAngle = sweep, useCenter = false,
                    topLeft = Offset(stroke, stroke), size = Size(size.width - stroke * 2, size.height - stroke * 2),
                    style = Stroke(stroke, cap = StrokeCap.Round),
                )
            }
            drawCircle(Color(0xFF1F242C), size.minDimension * .32f)
        }
        Image(painterResource(R.drawable.ic_status), null, Modifier.size(34.dp), colorFilter = ColorFilter.tint(Amber))
    }
}

@Composable
private fun SourceSwitch(key: String, onPick: (String) -> Unit) {
    Row(Modifier.clip(RoundedCornerShape(11.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(11.dp)).padding(3.dp)) {
        Status.SOURCES.forEach { s ->
            val on = s.key == key
            Box(Modifier.clip(RoundedCornerShape(8.dp)).background(if (on) Amber else Color.Transparent).clickable { onPick(s.key) }.padding(horizontal = 10.dp, vertical = 8.dp)) {
                Text(s.label, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = if (on) Ink else Muted)
            }
        }
    }
}

@Composable
private fun SelectionBar(n: Int, onCancel: () -> Unit, onSave: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(40.dp).clip(RoundedCornerShape(12.dp)).clickable(onClick = onCancel).semantics { contentDescription = "Cancel" }, contentAlignment = Alignment.Center) {
            Image(painterResource(R.drawable.ic_back), null, Modifier.size(20.dp), colorFilter = ColorFilter.tint(Text1))
        }
        Text("$n selected", color = Text1, fontWeight = FontWeight.Bold, fontSize = 18.sp, modifier = Modifier.weight(1f).padding(start = 6.dp))
        Button(onClick = onSave, shape = RoundedCornerShape(12.dp)) { Text("Save $n", fontWeight = FontWeight.Bold) }
    }
}

@Composable
private fun Chip(label: String, on: Boolean, onClick: () -> Unit) {
    Box(
        Modifier.clip(RoundedCornerShape(10.dp)).background(if (on) Amber else Card).border(1.dp, if (on) Amber else Line, RoundedCornerShape(10.dp))
            .clickable(onClick = onClick).padding(horizontal = 13.dp, vertical = 8.dp),
    ) { Text(label, color = if (on) Ink else Text1, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold) }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Tile(item: Status.Item, chosen: Boolean, saved: Boolean, onTap: () -> Unit, onHold: () -> Unit) {
    val context = LocalContext.current
    val thumb by produceState<androidx.compose.ui.graphics.ImageBitmap?>(null, item.uri) { value = Status.thumb(context, item, 300) }
    val pop = remember { Animatable(.85f) }
    LaunchedEffect(Unit) { pop.animateTo(1f, spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessMediumLow)) }
    Box(
        Modifier.aspectRatio(.75f).graphicsLayer { scaleX = pop.value * (if (chosen) .92f else 1f); scaleY = scaleX }
            .clip(RoundedCornerShape(14.dp)).background(Color(0xFF1A1E25))
            .border(if (chosen) 2.dp else 1.dp, if (chosen) Amber else Line, RoundedCornerShape(14.dp))
            .combinedClickable(onClick = onTap, onLongClick = onHold)
            .semantics { contentDescription = (if (item.video) "Video status " else "Photo status ") + item.name },
    ) {
        thumb?.let { Image(it, null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize()) }
        if (item.video) {
            Box(Modifier.align(Alignment.Center).size(34.dp).clip(CircleShape).background(Color(0x990B0D10)), contentAlignment = Alignment.Center) {
                Image(painterResource(R.drawable.ic_play), null, Modifier.size(16.dp))
            }
        }
        if (saved) Badge("Saved", Modifier.align(Alignment.BottomStart).padding(6.dp))
        if (chosen) {
            Box(Modifier.align(Alignment.TopEnd).padding(6.dp).size(22.dp).clip(CircleShape).background(Amber), contentAlignment = Alignment.Center) {
                Image(painterResource(R.drawable.ic_check), null, Modifier.size(14.dp))
            }
        }
    }
}

@Composable
private fun Badge(text: String, modifier: Modifier) {
    Text(text, color = Ink, fontSize = 10.sp, fontWeight = FontWeight.Bold, modifier = modifier.clip(RoundedCornerShape(6.dp)).background(Ok).padding(horizontal = 6.dp, vertical = 2.dp))
}

@Composable
private fun Empty(filter: String, app: String) {
    Column(Modifier.fillMaxWidth().padding(top = 40.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        StatusRing(Modifier.size(90.dp))
        Text(if (filter == "saved") "Nothing saved yet" else "No statuses yet", color = Text1, fontWeight = FontWeight.Bold, fontSize = 16.sp)
        Text(
            if (filter == "saved") "Open a status and tap Save." else "Open $app, watch some statuses, then come back.",
            color = Muted, fontSize = 13.sp, textAlign = TextAlign.Center,
        )
    }
}

/** Full screen, swipe between statuses; videos play on their own and loop. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Viewer(
    items: List<Status.Item>,
    start: Int,
    savedNames: Set<String>,
    pc: Device?,
    onClose: () -> Unit,
    onSave: (Status.Item) -> Unit,
    onRepost: (Status.Item) -> Unit,
    onShare: (Status.Item) -> Unit,
    onSend: (Status.Item, Device) -> Unit,
) {
    val pager = rememberPagerState(initialPage = start) { items.size }
    Box(Modifier.fillMaxSize().background(Color.Black)) {
        HorizontalPager(pager, Modifier.fillMaxSize(), key = { items[it].uri.toString() }) { page ->
            val item = items[page]
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                if (item.video) {
                    if (pager.currentPage == page) VideoPage(item) else Spacer(Modifier.fillMaxSize())
                } else {
                    val context = LocalContext.current
                    val pic by produceState<androidx.compose.ui.graphics.ImageBitmap?>(null, item.uri) { value = Status.full(context, item, 2048) }
                    pic?.let { Image(it, contentDescription = "Status ${item.name}", contentScale = ContentScale.Fit, modifier = Modifier.fillMaxSize()) }
                }
            }
        }
        // Progress dashes across the top, like WhatsApp's.
        Row(Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, top = 10.dp), horizontalArrangement = Arrangement.spacedBy(3.dp)) {
            if (items.size <= 30) items.indices.forEach { i ->
                Box(Modifier.weight(1f).height(3.dp).clip(RoundedCornerShape(2.dp)).background(if (i <= pager.currentPage) Amber else Color(0x55FFFFFF)))
            }
        }
        Row(Modifier.fillMaxWidth().padding(start = 8.dp, end = 12.dp, top = 22.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(44.dp).clip(CircleShape).clickable(onClick = onClose).semantics { contentDescription = "Close" }, contentAlignment = Alignment.Center) {
                Image(painterResource(R.drawable.ic_back), null, Modifier.size(22.dp), colorFilter = ColorFilter.tint(Color.White))
            }
            Text("${pager.currentPage + 1} of ${items.size}", color = Color.White, fontSize = 13.sp, modifier = Modifier.weight(1f))
        }
        val item = items[pager.currentPage.coerceIn(0, items.size - 1)]
        val isSaved = item.name in savedNames
        Row(
            Modifier.align(Alignment.BottomCenter).fillMaxWidth().background(Brush.verticalGradient(listOf(Color.Transparent, Color(0xCC000000))))
                .padding(horizontal = 12.dp, vertical = 18.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
        ) {
            Action(if (isSaved) R.drawable.ic_check else R.drawable.ic_tab_grab, if (isSaved) "Saved" else "Save", primary = !isSaved) { if (!isSaved) onSave(item) }
            Action(R.drawable.ic_status, "Repost") { onRepost(item) }
            Action(R.drawable.ic_transfer, "Share") { onShare(item) }
            if (pc != null) Action(R.drawable.ic_pc, "To ${pc.name.substringBefore(' ').take(10)}") { onSend(item, pc) }
        }
    }
}

@Composable
private fun VideoPage(item: Status.Item) {
    AndroidView(
        factory = { ctx ->
            VideoView(ctx).apply {
                setVideoURI(item.uri)
                setOnPreparedListener { mp -> mp.isLooping = true; start() }
            }
        },
        onRelease = { it.stopPlayback() },
        modifier = Modifier.fillMaxSize().semantics { contentDescription = "Status ${item.name}" },
    )
}

@Composable
private fun Action(icon: Int, label: String, primary: Boolean = false, onClick: () -> Unit) {
    Column(
        Modifier.clip(RoundedCornerShape(14.dp)).clickable(onClick = onClick).padding(horizontal = 6.dp, vertical = 4.dp).semantics { contentDescription = label },
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier.size(50.dp).clip(CircleShape).background(if (primary) Amber else Color(0x33FFFFFF)),
            contentAlignment = Alignment.Center,
        ) { Image(painterResource(icon), null, Modifier.size(22.dp), colorFilter = ColorFilter.tint(if (primary) Ink else Color.White)) }
        Spacer(Modifier.height(5.dp))
        Text(label, color = Color.White, fontSize = 11.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}
