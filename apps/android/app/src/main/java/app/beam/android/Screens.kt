package app.beam.android

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch

// Colours from the design canvas ("Phone · Home").
internal val Bg = Color(0xFF0F1216)
internal val Card = Color(0xFF161A20)
internal val Line = Color(0xFF23272F)
internal val Line2 = Color(0xFF343A45)
internal val Text1 = Color(0xFFF2F4F7)
internal val Muted = Color(0xFFA8AFB9)
internal val Amber = Color(0xFFFDAE20)
internal val AmberBg = Color(0xFF1E1810)
internal val Ink = Color(0xFF0B0D10)
internal val Ok = Color(0xFF3DDC97)
internal val Bad = Color(0xFFFF8A7A)

private val Scheme = darkColorScheme(
    primary = Amber, onPrimary = Ink, background = Bg, onBackground = Text1,
    surface = Card, onSurface = Text1, surfaceVariant = Card, onSurfaceVariant = Muted, outline = Line2,
    surfaceContainerHigh = Card, error = Bad,
)

@Composable
fun BeamApp(activity: MainActivity) {
    MaterialTheme(colorScheme = Scheme) {
        val state by Beam.state.collectAsState()
        val questions by Beam.questions.collectAsState()
        val transfer by Beam.transfer.collectAsState()
        val shared by activity.sharedUris
        val snackbar = remember { SnackbarHostState() }
        val scope = rememberCoroutineScope()
        val context = LocalContext.current
        var pairingWanted by rememberSaveable { mutableStateOf(false) }
        var selectedId by rememberSaveable { mutableStateOf<String?>(null) }
        var tab by rememberSaveable { mutableStateOf("home") }
        val sharedLink by activity.sharedLink
        LaunchedEffect(sharedLink) { if (sharedLink != null) tab = "grab" }

        LaunchedEffect(Unit) {
            Beam.messages.collect { f ->
                if (f.ok && f.message.startsWith("Paired")) pairingWanted = false
                snackbar.showSnackbar(f.message)
            }
        }
        fun say(msg: String?) {
            if (msg != null) scope.launch { snackbar.showSnackbar(msg) }
        }

        // The device the Send card points at: the one picked, else the first nearby, else the first paired.
        val device = state.paired.firstOrNull { it.id == selectedId }
            ?: state.paired.firstOrNull { it.nearby } ?: state.paired.firstOrNull()

        Scaffold(
            containerColor = Bg,
            snackbarHost = { SnackbarHost(snackbar) },
            bottomBar = { BottomTabs(tab) { tab = it } },
        ) { pad ->
            if (tab == "grab") {
                Box(Modifier.fillMaxSize().padding(pad)) {
                    GrabScreen(
                        laptop = state.paired.firstOrNull { it.nearby } ?: state.paired.firstOrNull { it.address != null },
                        incoming = sharedLink,
                        onIncomingTaken = { activity.sharedLink.value = null },
                        onBeam = { id, uri -> say(Beam.send(context, id, listOf(uri))) },
                    )
                }
                return@Scaffold
            }
            LazyColumn(
                modifier = Modifier.fillMaxSize().padding(pad),
                contentPadding = PaddingValues(horizontal = 20.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                item { TopBar(state) }
                state.listenError?.let { item { Notice(it, isError = true) } }
                item { BatteryNotice() }

                val showPairing = state.paired.isEmpty() || pairingWanted || state.pairingSecondsLeft > 0
                if (device != null) {
                    item {
                        DeviceCard(
                            device = device,
                            others = state.paired.filter { it.id != device.id },
                            onSwitch = { selectedId = it.id },
                            onPairAnother = { pairingWanted = true },
                            onForget = { say(BeamCore.forget(device.id)) },
                        )
                    }
                    item { SendCard(device) { uris -> say(Beam.send(context, device.id, uris)) } }
                }
                transfer?.let { item { TransferCard(it) } }
                if (showPairing) {
                    item {
                        PairingCard(
                            state = state,
                            canClose = state.paired.isNotEmpty(),
                            onPair = { say(BeamCore.pairWith(it.id, null)) },
                            onPairIp = { say(BeamCore.pairWith(null, it)) },
                            onOpenWindow = { BeamCore.openPairing() },
                            onClose = { pairingWanted = false; BeamCore.closePairing() },
                        )
                    }
                }
                item { SectionTitle("Recent") }
                if (state.received.isEmpty()) {
                    item { Text("Files from your PC are saved in Downloads › Beam.", color = Muted, fontSize = 13.sp) }
                } else {
                    items(state.received, key = { it.path + it.at }) { r -> ReceivedRow(r) { say(open(context, r)) } }
                }
                item { Footer(state) }
            }
        }

        questions.firstOrNull()?.let { q -> QuestionDialog(q) { yes -> Beam.answer(q, yes) } }

        if (shared.isNotEmpty()) {
            ShareDialog(
                count = shared.size,
                devices = state.paired,
                onPick = { d ->
                    say(Beam.send(context, d.id, shared))
                    activity.sharedUris.value = emptyList()
                },
                onCancel = { activity.sharedUris.value = emptyList() },
            )
        }
    }
}

// ------------------------------------------------------------------ pieces

@Composable
private fun BottomTabs(tab: String, onPick: (String) -> Unit) {
    Row(
        Modifier.fillMaxWidth().background(Color(0xFF0E1014)).border(1.dp, Color(0xFF1C2027))
            .navigationBarsPadding().height(64.dp),
    ) {
        listOf(Triple("home", "Home", R.drawable.ic_tab_home), Triple("grab", "Grab", R.drawable.ic_tab_grab)).forEach { (key, label, icon) ->
            val on = tab == key
            Column(
                Modifier.weight(1f).fillMaxSize().clickable { onPick(key) }.semantics { contentDescription = label },
                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
            ) {
                Image(
                    painterResource(icon), contentDescription = null, modifier = Modifier.size(22.dp),
                    colorFilter = androidx.compose.ui.graphics.ColorFilter.tint(if (on) Amber else Color(0xFF8A929E)),
                )
                Text(label, fontSize = 11.5.sp, color = if (on) Amber else Color(0xFF8A929E), fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal)
            }
        }
    }
}

@Composable
private fun TopBar(state: BeamState) {
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().padding(top = 4.dp)) {
        Image(painterResource(R.drawable.beam_logo), contentDescription = null, modifier = Modifier.size(28.dp))
        Spacer(Modifier.width(10.dp))
        Text("Beam", fontWeight = FontWeight.Bold, fontSize = 20.sp, color = Text1)
        Spacer(Modifier.weight(1f))
        if (state.me.isNotEmpty()) Text(state.me, color = Muted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun SectionTitle(text: String) = Text(text, fontWeight = FontWeight.SemiBold, fontSize = 14.sp, color = Text1)

@Composable
private fun Panel(modifier: Modifier = Modifier, highlight: Boolean = false, content: @Composable () -> Unit) {
    Box(
        modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(18.dp))
            .background(if (highlight) AmberBg else Card)
            .border(if (highlight) 1.5.dp else 1.dp, if (highlight) Amber else Line, RoundedCornerShape(18.dp))
            .padding(16.dp),
    ) { content() }
}

@Composable
private fun Notice(text: String, isError: Boolean) {
    Panel { Text(text, color = if (isError) Bad else Text1, fontSize = 13.sp) }
}

/** itel, Tecno and Infinix phones stop background apps aggressively; ask once to let Beam run. */
@Composable
private fun BatteryNotice() {
    val context = LocalContext.current
    val pm = context.getSystemService(PowerManager::class.java)
    var dismissed by rememberSaveable { mutableStateOf(false) }
    if (dismissed || pm == null || pm.isIgnoringBatteryOptimizations(context.packageName)) return
    Panel {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Let Beam run in the background", fontWeight = FontWeight.SemiBold, color = Text1)
            Text(
                "Otherwise your phone may stop Beam to save battery, and your PC can't reach it. In the list, find Beam and choose \"Don't optimise\" or \"Allow\".",
                color = Muted, fontSize = 13.sp,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = {
                    try {
                        context.startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
                    } catch (_: ActivityNotFoundException) {
                        context.startActivity(Intent(Settings.ACTION_SETTINGS))
                    }
                }) { Text("Open battery settings") }
                TextButton(onClick = { dismissed = true }) { Text("Later", color = Muted) }
            }
        }
    }
}

@Composable
private fun DeviceCard(device: Device, others: List<Device>, onSwitch: (Device) -> Unit, onPairAnother: () -> Unit, onForget: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    var confirmForget by remember { mutableStateOf(false) }
    Panel {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(44.dp).clip(RoundedCornerShape(12.dp)).background(Color(0xFF1F242C)), contentAlignment = Alignment.Center) {
                Image(painterResource(R.drawable.ic_laptop), contentDescription = null, modifier = Modifier.size(22.dp))
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(device.name, fontWeight = FontWeight.SemiBold, color = Text1, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.size(7.dp).clip(CircleShape).background(if (device.nearby) Ok else Color(0xFF6E7683)))
                    Spacer(Modifier.width(6.dp))
                    Text(
                        when {
                            device.nearby -> "On this network · no data used"
                            device.address != null -> "Not seen on this network just now"
                            else -> "Not on this network"
                        },
                        color = Muted, fontSize = 12.sp,
                    )
                }
            }
            Box {
                TextButton(onClick = { menu = true }) { Text(if (others.isEmpty()) "More" else "Switch", color = Amber) }
                DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                    others.forEach { d -> DropdownMenuItem(text = { Text(d.name) }, onClick = { menu = false; onSwitch(d) }) }
                    DropdownMenuItem(text = { Text("Pair another device") }, onClick = { menu = false; onPairAnother() })
                    DropdownMenuItem(text = { Text("Forget ${device.name}") }, onClick = { menu = false; confirmForget = true })
                }
            }
        }
    }
    if (confirmForget) {
        AlertDialog(
            onDismissRequest = { confirmForget = false },
            title = { Text("Forget ${device.name}?") },
            text = { Text("It won't be able to send to this phone, or receive from it, until you pair again.") },
            confirmButton = { TextButton(onClick = { confirmForget = false; onForget() }) { Text("Forget") } },
            dismissButton = { TextButton(onClick = { confirmForget = false }) { Text("Keep") } },
            containerColor = Card,
        )
    }
}

@Composable
private fun SendCard(device: Device, onPicked: (List<Uri>) -> Unit) {
    // Discovery can be blocked on some routers; a PC paired by IP is still worth trying.
    val canSend = device.nearby || device.address != null
    val photos = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia()) { onPicked(it) }
    val files = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { onPicked(it) }
    Panel(highlight = canSend) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Send to ${device.name}", fontWeight = FontWeight.Bold, fontSize = 20.sp, color = Text1)
            Text(
                if (canSend) "Photos, videos and files. Straight to your PC, no data used."
                else "Open Beam on your PC, on the same Wi-Fi or this phone's hotspot.",
                color = Muted, fontSize = 13.sp,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                BigButton("Photos", Modifier.weight(1f), enabled = canSend) {
                    photos.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
                }
                BigButton("Files", Modifier.weight(1f), enabled = canSend) { files.launch(arrayOf("*/*")) }
            }
        }
    }
}

@Composable
private fun BigButton(label: String, modifier: Modifier, enabled: Boolean, onClick: () -> Unit) {
    Button(
        onClick = onClick, enabled = enabled, modifier = modifier.height(52.dp), shape = RoundedCornerShape(14.dp),
        colors = ButtonDefaults.buttonColors(containerColor = Amber, contentColor = Ink, disabledContainerColor = Color(0xFF2A2E35), disabledContentColor = Muted),
    ) { Text(label, fontWeight = FontWeight.SemiBold, fontSize = 15.sp) }
}

@Composable
private fun TransferCard(t: Transfer) {
    Panel {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row {
                val title = when (t.direction) {
                    "in" -> "Receiving from ${t.peer}"
                    "out" -> "Sending to ${t.peer}"
                    else -> "Getting files ready…"
                }
                Text(title, fontWeight = FontWeight.SemiBold, color = Text1, modifier = Modifier.weight(1f))
                if (t.direction != "prep") Text("${t.percent}%", fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Bold, color = Text1)
            }
            if (t.direction == "prep") LinearProgressIndicator(modifier = Modifier.fillMaxWidth(), color = Amber, trackColor = Color(0xFF262B34))
            else LinearProgressIndicator(progress = { t.percent / 100f }, modifier = Modifier.fillMaxWidth(), color = Amber, trackColor = Color(0xFF262B34))
            Text(
                if (t.direction == "prep") "Checking each file so it can resume if the connection drops."
                else "${t.file} · ${humanSize(t.done)} of ${humanSize(t.total)} · picks up where it stopped if cut",
                color = Muted, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun PairingCard(
    state: BeamState,
    canClose: Boolean,
    onPair: (Device) -> Unit,
    onPairIp: (String) -> Unit,
    onOpenWindow: () -> Unit,
    onClose: () -> Unit,
) {
    var ip by rememberSaveable { mutableStateOf("") }
    Panel(highlight = true) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Pair with your PC", fontWeight = FontWeight.Bold, fontSize = 18.sp, color = Text1)
            Text("1. On your PC, open Beam and click Pair a phone.\n2. Tap your PC below. Both screens will show the same four words.", color = Muted, fontSize = 13.sp)
            if (state.nearby.isEmpty()) {
                Text("Looking for PCs with Beam open on this network…", color = Muted, fontSize = 13.sp)
            }
            state.nearby.forEach { d ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Card).padding(12.dp),
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(d.name, fontWeight = FontWeight.SemiBold, color = Text1)
                        Text(d.address ?: "", color = Muted, fontSize = 12.sp)
                    }
                    Button(onClick = { onPair(d) }) { Text("Pair") }
                }
            }
            Text("Or type the IP shown in Beam on your PC", color = Muted, fontSize = 12.sp)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = ip, onValueChange = { ip = it.trim() }, singleLine = true, placeholder = { Text("192.168.43.10") },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
                    keyboardActions = KeyboardActions(onGo = { onPairIp(ip) }),
                    modifier = Modifier.weight(1f),
                    colors = OutlinedTextFieldDefaults.colors(focusedBorderColor = Amber, unfocusedBorderColor = Line2),
                )
                OutlinedButton(onClick = { onPairIp(ip) }, border = BorderStroke(1.dp, Line2)) { Text("Pair", color = Text1) }
            }
            if (state.pairingSecondsLeft > 0) {
                val m = state.pairingSecondsLeft / 60
                val s = (state.pairingSecondsLeft % 60).toString().padStart(2, '0')
                Text("This phone can be found for $m:$s. On your PC, click Pair next to ${state.me}.", color = Amber, fontSize = 13.sp)
            } else {
                TextButton(onClick = onOpenWindow, contentPadding = PaddingValues(0.dp)) {
                    Text("Can't see your PC? Let your PC find this phone instead", color = Amber, fontSize = 13.sp)
                }
            }
            if (canClose) TextButton(onClick = onClose, contentPadding = PaddingValues(0.dp)) { Text("Cancel", color = Muted) }
        }
    }
}

@Composable
private fun ReceivedRow(r: Received, onOpen: () -> Unit) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Card).border(1.dp, Line, RoundedCornerShape(14.dp))
            .clickable(onClick = onOpen).padding(12.dp).semantics { contentDescription = "Open ${r.name}" },
    ) {
        Box(Modifier.size(40.dp).clip(RoundedCornerShape(10.dp)).background(Color(0xFF2A1F12)), contentAlignment = Alignment.Center) {
            Text(r.name.substringAfterLast('.', "FILE").take(4).uppercase(), color = Amber, fontSize = 10.sp, fontWeight = FontWeight.Bold)
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(r.name, color = Text1, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text("${humanSize(r.size)} · from ${r.from} · ${ago(r.at)}", color = Muted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

@Composable
private fun Footer(state: BeamState) {
    Column(Modifier.fillMaxWidth().padding(vertical = 8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Text("Encrypted · TLS 1.3 · 0 MB data", color = Muted, fontSize = 12.sp)
        if (state.addresses.isNotEmpty()) {
            Text("This phone: ${state.addresses.joinToString()} · ID ${state.short}", color = Muted, fontSize = 11.sp, textAlign = TextAlign.Center)
        }
    }
}

@Composable
private fun QuestionDialog(q: Question, answer: (Boolean) -> Unit) {
    when (q) {
        is Question.Pair -> AlertDialog(
            onDismissRequest = { },
            title = { Text("Do these words match your PC?") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(
                        (if (q.askedByThem) "${q.from} wants to pair. " else "Pairing with ${q.from}. ") +
                            "Check its screen: this makes sure you're connecting to your own PC.",
                        color = Muted,
                    )
                    q.words.chunked(2).forEach { row ->
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            row.forEach { w ->
                                Box(
                                    Modifier.weight(1f).clip(RoundedCornerShape(12.dp)).background(AmberBg)
                                        .border(1.dp, Color(0xFF4A3A1A), RoundedCornerShape(12.dp)).padding(vertical = 12.dp),
                                    contentAlignment = Alignment.Center,
                                ) { Text(w.replaceFirstChar { it.uppercase() }, fontSize = 20.sp, fontWeight = FontWeight.Bold, color = Text1) }
                            }
                        }
                    }
                }
            },
            confirmButton = { Button(onClick = { answer(true) }) { Text("They match") } },
            dismissButton = { TextButton(onClick = { answer(false) }) { Text("Not a match", color = Muted) } },
            containerColor = Card,
        )
        is Question.Offer -> AlertDialog(
            onDismissRequest = { },
            title = { Text("${q.from} wants to send ${q.files.size} file${if (q.files.size == 1) "" else "s"}") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text("${humanSize(q.total)} · saved to Downloads › Beam", color = Muted)
                    q.files.take(6).forEach { f ->
                        Row {
                            Text(f.name, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f), color = Text1)
                            Spacer(Modifier.width(8.dp))
                            Text(humanSize(f.size), color = Muted)
                        }
                    }
                    if (q.files.size > 6) Text("and ${q.files.size - 6} more", color = Muted)
                }
            },
            confirmButton = { Button(onClick = { answer(true) }) { Text("Accept") } },
            dismissButton = { TextButton(onClick = { answer(false) }) { Text("Decline", color = Muted) } },
            containerColor = Card,
        )
    }
}

@Composable
private fun ShareDialog(count: Int, devices: List<Device>, onPick: (Device) -> Unit, onCancel: () -> Unit) {
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text("Send $count item${if (count == 1) "" else "s"} to…") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (devices.isEmpty()) Text("Pair your PC first: open Beam, then follow Pair with your PC.", color = Muted)
                devices.forEach { d ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Bg)
                            .clickable(enabled = d.nearby || d.address != null) { onPick(d) }.padding(14.dp),
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text(d.name, color = if (d.nearby || d.address != null) Text1 else Muted, fontWeight = FontWeight.SemiBold)
                            Text(
                                when {
                                    d.nearby -> "On this network"
                                    d.address != null -> "Not seen on this network just now"
                                    else -> "Not on this network"
                                },
                                color = Muted, fontSize = 12.sp,
                            )
                        }
                    }
                }
            }
        },
        confirmButton = {},
        dismissButton = { TextButton(onClick = onCancel) { Text("Cancel", color = Muted) } },
        containerColor = Card,
    )
}

// ---------------------------------------------------------------- helpers

/** Open a received file. Returns a sentence to show if it can't be opened. */
private fun open(context: Context, r: Received): String? {
    if (!r.path.startsWith("content://")) return "Saved in Downloads › Beam."
    val uri = Uri.parse(r.path)
    val type = context.contentResolver.getType(uri) ?: Beam.mimeOf(r.name)
    val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    return try {
        context.startActivity(Intent.createChooser(view, r.name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        null
    } catch (_: ActivityNotFoundException) {
        "No app on this phone can open ${r.name}. It's in Downloads › Beam."
    } catch (_: SecurityException) {
        "${r.name} was moved or deleted."
    }
}

private fun ago(unixSecs: Long): String {
    val s = System.currentTimeMillis() / 1000 - unixSecs
    return when {
        s < 60 -> "just now"
        s < 3600 -> "${s / 60} min ago"
        s < 86400 -> "${s / 3600} h ago"
        else -> "${s / 86400} d ago"
    }
}
