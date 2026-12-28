package wiki.locker.remote

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import wiki.locker.remote.core.Device
import wiki.locker.remote.core.Machine
import wiki.locker.remote.core.Service
import wiki.locker.remote.core.Trouble
import wiki.locker.remote.core.Inventory as MachineView

private val edge = Modifier.padding(horizontal = 20.dp)

@Composable
fun App(model: RemoteModel) {
    val snack = remember { SnackbarHostState() }
    LaunchedEffect(Unit) {
        model.notices.collect { notice ->
            snack.currentSnackbarData?.dismiss()
            launch { snack.showSnackbar(notice) }
        }
    }
    BackHandler(enabled = model.stack.size > 1) { model.back() }
    Scaffold(
        containerColor = Paint.paper,
        snackbarHost = {
            SnackbarHost(snack) { notice ->
                val shape = RoundedCornerShape(26.dp)
                Text(
                    notice.visuals.message,
                    Modifier.padding(horizontal = 20.dp, vertical = 12.dp).fillMaxWidth().shadow(8.dp, shape).background(Paint.ink, shape)
                        .padding(horizontal = 22.dp, vertical = 14.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    style = Type.body.copy(color = Paint.ivory), textAlign = TextAlign.Center,
                )
            }
        },
    ) { inner ->
        Column(Modifier.padding(inner).fillMaxSize().imePadding()) {
            val at = model.stack.last()
            // Stays put above every screen of the demo machine, however far the screen scrolls.
            demoNote(model, at)?.let { DemoNote(it, edge.padding(top = 8.dp, bottom = 6.dp)) }
            when (at) {
                Screen.Home -> Home(model)
                Screen.Add -> Add(model)
                is Screen.Verify -> Verify(model, at)
                is Screen.Machine -> MachineScreen(model, at)
                is Screen.Logs -> Logs(model, at)
            }
        }
    }
}

/** What a screen of the demo machine says about itself. Null on every other screen. */
private fun demoNote(model: RemoteModel, at: Screen): String? = when {
    at is Screen.Verify && at.seen.demo -> "A sample machine built into the app, with no real key to compare. Save it to look around."
    at is Screen.Machine && model.demo(at.index) -> "Sample data. Not a real machine, and nothing is sent anywhere."
    at is Screen.Logs && model.demo(at.index) -> "Sample log lines from the demo machine."
    else -> null
}

@Composable
private fun Page(bottom: Int = 24, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).then(edge).padding(top = 8.dp, bottom = bottom.dp), content = content)
}

private fun copy(context: Context, device: Device, model: RemoteModel) {
    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Locker Remote key", device.key))
    model.notices.tryEmit("Key copied")
}

@Composable
private fun Home(model: RemoteModel) {
    var showKey by remember { mutableStateOf(false) }
    val listing = model.listing
    Box(Modifier.fillMaxSize()) {
        Page(bottom = 104) {
            Bar("Locker Remote", logo = true) { IconTap(Glyph.key, "This phone’s key", { showKey = true }) }
            val machines = listing?.machines.orEmpty()
            if (machines.isEmpty()) {
                Stage(
                    R.drawable.pip_plug_in, "No machines yet",
                    "Add a Linux machine that runs Locker to watch and control its services from here.", Modifier.padding(top = 56.dp),
                )
            } else {
                machines.forEachIndexed { index, machine ->
                    MachineCard(machine) { model.open(Screen.Machine(index)) }
                    Spacer(Modifier.height(12.dp))
                }
                Row(
                    Modifier.padding(top = 14.dp).fillMaxWidth().background(Paint.panel, RoundedCornerShape(20.dp)).padding(14.dp),
                    Arrangement.spacedBy(14.dp), Alignment.CenterVertically,
                ) {
                    Image(painterResource(R.drawable.pip_stargazing), null, Modifier.size(72.dp))
                    Column {
                        Text("Clusters are next", style = Type.label)
                        Text("Native clusters stay in Locker Desktop for now.", style = Type.small)
                    }
                }
            }
        }
        Go(
            "Add a machine", Modifier.align(Alignment.BottomCenter).then(edge).padding(bottom = 16.dp).shadow(10.dp, RoundedCornerShape(27.dp)),
            icon = Glyph.plus,
        ) { model.open(Screen.Add) }
    }
    if (showKey && listing != null) DeviceSheet(model, listing.device) { showKey = false }
}

@Composable
private fun MachineCard(machine: Machine, onClick: () -> Unit) {
    val shape = RoundedCornerShape(20.dp)
    Row(
        Modifier.fillMaxWidth().clip(shape).background(Paint.card).border(1.5.dp, Paint.rule, shape)
            .clickable(role = Role.Button, onClick = onClick).padding(start = 18.dp, end = 12.dp, top = 16.dp, bottom = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(machine.name, Modifier.weight(1f, fill = false), style = Type.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (machine.demo) DemoTag()
            }
            Text(place(machine), style = Type.mono, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Icon(Glyph.next, null, tint = Paint.soft)
    }
}

private fun place(machine: Machine) =
    "${machine.user}@${machine.address}" + if (machine.port.toInt() == 22) "" else ":${machine.port}"

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Sheet(onDismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    // Opens at its full height. At half height the last button sat below the screen.
    ModalBottomSheet(
        onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = Paint.paper, shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
    ) {
        Column(edge.navigationBarsPadding().padding(bottom = 22.dp), Arrangement.spacedBy(10.dp), content = content)
    }
}

@Composable
private fun DeviceSheet(model: RemoteModel, device: Device, onDismiss: () -> Unit) {
    val context = LocalContext.current
    Sheet(onDismiss) {
        Text("This phone’s key", style = Type.title)
        Text("Machines trust this phone by this key. It was made on this device, and its private half never leaves it.", style = Type.soft)
        Print("Public key", device.key)
        Text(device.fingerprint, style = Type.mono)
        Go("Copy key", icon = Glyph.copy) { copy(context, device, model) }
    }
}

@Composable
private fun Field(
    label: String, value: String, modifier: Modifier = Modifier, placeholder: String = "",
    keyboard: KeyboardType = KeyboardType.Ascii, secret: Boolean = false, sentence: Boolean = false,
    onDone: (() -> Unit)? = null, onChange: (String) -> Unit,
) {
    Column(modifier) {
        Text(label, Modifier.padding(bottom = 6.dp), style = Type.label)
        OutlinedTextField(
            value, onChange, Modifier.fillMaxWidth(), singleLine = true, textStyle = Type.body,
            placeholder = { Text(placeholder, style = Type.soft, maxLines = 1) },
            visualTransformation = if (secret) PasswordVisualTransformation() else VisualTransformation.None,
            keyboardOptions = KeyboardOptions(
                capitalization = if (sentence) KeyboardCapitalization.Sentences else KeyboardCapitalization.None,
                autoCorrectEnabled = false, keyboardType = keyboard, imeAction = if (onDone != null) ImeAction.Done else ImeAction.Next,
            ),
            keyboardActions = KeyboardActions(onDone = { onDone?.invoke() }),
            shape = RoundedCornerShape(16.dp),
            colors = OutlinedTextFieldDefaults.colors(
                focusedBorderColor = Paint.ink, unfocusedBorderColor = Paint.rule, cursorColor = Paint.ink,
                focusedContainerColor = Paint.card, unfocusedContainerColor = Paint.card,
            ),
        )
    }
}

@Composable
private fun Add(model: RemoteModel) {
    val d = model.draft
    Page {
        Bar("Add a machine", onBack = { model.back() })
        Text(
            "Use the address and account you sign in to with SSH. The machine needs Locker installed for that account.",
            Modifier.padding(bottom = 18.dp), style = Type.soft,
        )
        Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Field("Name", d.name, placeholder = "Build box", sentence = true) { model.draft = d.copy(name = it.take(40)) }
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Field("Address", d.address, Modifier.weight(1f), "192.168.1.20", KeyboardType.Uri) { model.draft = d.copy(address = it.take(253)) }
                Field("Port", d.port, Modifier.width(104.dp), keyboard = KeyboardType.Number) {
                    model.draft = d.copy(port = it.filter(Char::isDigit).take(5))
                }
            }
            val ready = !model.working && d.name.isNotBlank() && d.address.isNotBlank() && d.user.isNotBlank()
            Field("Account", d.user, placeholder = "deploy", onDone = { if (ready) model.probe() }) { model.draft = d.copy(user = it.take(32)) }
            model.formError?.let { Warn(it) }
            Go(if (model.working) "Asking for its key…" else "Check this machine", enabled = ready) { model.probe() }
        }
        Column(Modifier.fillMaxWidth().padding(top = 30.dp), Arrangement.spacedBy(8.dp), Alignment.CenterHorizontally) {
            Text("No machine yet?", style = Type.label)
            Quiet("Try the demo") { model.tryDemo() }
            Text("A sample machine built into the app. It connects to nothing.", style = Type.small, textAlign = TextAlign.Center)
        }
    }
}

@Composable
private fun Verify(model: RemoteModel, at: Screen.Verify) {
    Page {
        Bar(at.draft.name.trim(), onBack = { model.back() })
        Stage(
            R.drawable.pip_guard, "Is this your machine?",
            "Compare this fingerprint with the one the machine prints. Save only if every character matches.",
        ) {
            Print("Host key fingerprint", at.seen.fingerprint)
            Print("On the machine, run", "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub")
            Go("They match. Save", enabled = !model.working) { model.save(at) }
            Quiet("Cancel") { model.back() }
        }
    }
}

@Composable
private fun Refresh(busy: Boolean, onClick: () -> Unit) {
    val turn = rememberInfiniteTransition(label = "refresh")
    val angle by turn.animateFloat(0f, 360f, infiniteRepeatable(tween(900, easing = LinearEasing)), label = "angle")
    IconTap(Glyph.turn, "Refresh", { if (!busy) onClick() }, Modifier.rotate(if (busy) angle else 0f))
}

@Composable
private fun MachineScreen(model: RemoteModel, at: Screen.Machine) {
    val machine = model.listing?.machines?.getOrNull(at.index) ?: return
    var picked by remember { mutableStateOf<Service?>(null) }
    Page {
        Bar(machine.name, onBack = { model.back() }) { Refresh(model.machine is Load.Busy) { model.load(at.index) } }
        when (val state = model.machine) {
            Load.Busy -> Stage(R.drawable.pip_wave, "Calling ${machine.name}", "Opening a secure session.", Modifier.padding(top = 56.dp))
            is Load.Failed -> Problem(model, at.index, machine, state.trouble)
            is Load.Ready -> Inventory(model, at.index, machine, state.value) { picked = it }
        }
    }
    picked?.let { service -> ServiceSheet(model, at.index, service) { picked = null } }
}

@Composable
private fun Problem(model: RemoteModel, index: Int, machine: Machine, trouble: Trouble) {
    val context = LocalContext.current
    val again = @Composable { Go("Try again") { model.load(index) } }
    when (trouble) {
        is Trouble.Key -> {
            // Kept out of saved state on purpose: the password lives for this screen only.
            var password by remember { mutableStateOf("") }
            val keyboard = LocalSoftwareKeyboardController.current
            val trust = {
                if (password.isNotEmpty() && !model.working) {
                    keyboard?.hide()
                    model.authorize(index, password)
                    password = ""
                }
            }
            Stage(
                R.drawable.pip_guard, "Trust this phone",
                "${machine.name} doesn’t know this phone’s key yet. Enter the account password once and Locker Remote adds the key. The password is not saved.",
                small = true,
            ) {
                Field("Password for ${machine.user}", password, keyboard = KeyboardType.Password, secret = true, onDone = trust) { password = it }
                Go(if (model.working) "Signing in…" else "Add this phone’s key", enabled = password.isNotEmpty() && !model.working, onClick = trust)
                Text("or add it yourself", Modifier.padding(top = 6.dp), style = Type.small)
                Quiet("Copy this phone’s key", icon = Glyph.copy) { model.listing?.let { copy(context, it.device, model) } }
                Text("Paste it as a new line in ~/.ssh/authorized_keys on the machine, then try again.", style = Type.mono, textAlign = TextAlign.Center)
                Quiet("Try again") { model.load(index) }
            }
        }
        is Trouble.Changed -> Stage(R.drawable.pip_guard, "This isn’t the key you saved") {
            Warn(trouble.reason)
            Armed("Forget this machine", "Tap again to forget it", risk = true) { model.forget(index) }
        }
        is Trouble.Missing -> Stage(
            R.drawable.pip_investigate, "Locker isn’t installed here",
            "Install Locker for ${machine.user} on ${machine.name} with the guide on locker.wiki, or from Locker Desktop under Remotes, then try again.",
        ) { again() }
        is Trouble.Unreachable -> Stage(R.drawable.pip_nap, "Can’t reach ${machine.name}", trouble.reason) { again() }
        else -> Stage(R.drawable.pip_facepalm, "That didn’t work", trouble.reason) { again() }
    }
}

@Composable
private fun Inventory(model: RemoteModel, index: Int, machine: Machine, view: MachineView, onPick: (Service) -> Unit) {
    Text(place(machine), style = Type.mono)
    Row(Modifier.padding(top = 6.dp, bottom = 20.dp), Arrangement.spacedBy(8.dp)) {
        Chip("${view.services.count { up(it.state) }}/${view.services.size}", "running")
        Chip("${view.images}", if (view.images == 1uL) "image" else "images")
        Chip("${view.volumes}", if (view.volumes == 1uL) "volume" else "volumes")
    }
    if (view.services.isEmpty() && view.unread.isEmpty()) {
        Stage(R.drawable.pip_nap, "Nothing is deployed here yet", "Projects you start on this machine show up here.")
    }
    val shape = RoundedCornerShape(20.dp)
    for (project in view.projects) {
        val rows = view.services.filter { it.project == project }
        if (rows.isEmpty() && project !in view.unread) continue
        Text(project.uppercase(), Modifier.padding(start = 4.dp, bottom = 10.dp), style = Type.caps)
        if (rows.isEmpty()) {
            Text(
                "Can’t read this project right now. It is busy, or an older Locker started it.",
                Modifier.padding(start = 4.dp, bottom = 22.dp), style = Type.body,
            )
            continue
        }
        Column(Modifier.padding(bottom = 22.dp).fillMaxWidth().clip(shape).background(Paint.card).border(1.5.dp, Paint.rule, shape)) {
            rows.forEachIndexed { at, service ->
                if (at > 0) Box(Modifier.fillMaxWidth().height(1.5.dp).background(Paint.rule))
                ServiceRow(service) { onPick(service) }
            }
        }
    }
    Armed("Forget this machine", "Tap again to forget it", risk = true, plain = true, modifier = Modifier.padding(top = 20.dp)) { model.forget(index) }
}

@Composable
private fun Chip(count: String, label: String) {
    Row(Modifier.background(Paint.panel, RoundedCornerShape(14.dp)).padding(horizontal = 12.dp, vertical = 6.dp)) {
        Text(count, style = Type.name.copy(fontSize = 15.sp, lineHeight = 20.sp))
        Text(" $label", style = Type.body.copy(fontSize = 15.sp, lineHeight = 20.sp, color = Paint.ink))
    }
}

// A service with a health check reports "healthy" where one without reports "running".
private fun up(state: String) = state == "running" || state == "healthy"
private fun idle(state: String) = state == "stopped" || state == "exited"

@Composable
private fun ServiceRow(service: Service, onClick: () -> Unit) {
    val running = up(service.state)
    Row(
        Modifier.fillMaxWidth().heightIn(min = 68.dp).clickable(role = Role.Button, onClick = onClick).padding(horizontal = 16.dp, vertical = 12.dp),
        Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
    ) {
        val dot = when {
            running -> Paint.dot
            idle(service.state) -> Color(0xFFB9C4C2)
            service.state == "unhealthy" -> Paint.danger
            else -> Paint.amber
        }
        Box(
            Modifier.size(20.dp).background(if (idle(service.state)) Color.Transparent else dot.copy(alpha = .16f), CircleShape)
                .semantics { contentDescription = service.state },
            Alignment.Center,
        ) { Box(Modifier.size(12.dp).background(dot, CircleShape)) }
        Column(Modifier.weight(1f)) {
            Text(service.name, style = Type.label.copy(fontSize = 17.sp), maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(service.image.orEmpty(), style = Type.mono, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Text(if (running) size(service.memoryBytes) else service.state, style = Type.mono)
    }
}

@Composable
private fun ServiceSheet(model: RemoteModel, index: Int, service: Service, onDismiss: () -> Unit) {
    val act = { action: String, done: String ->
        model.act(index, service, action, done)
        onDismiss()
    }
    Sheet(onDismiss) {
        Text(service.name, style = Type.title)
        Text("${service.project} · ${service.image ?: "unknown image"}", Modifier.padding(bottom = 4.dp), style = Type.mono)
        if (model.demo(index)) DemoNote("Sample data. Starting and stopping here changes nothing real.")
        Row(Modifier.padding(bottom = 8.dp), Arrangement.spacedBy(8.dp)) {
            for ((label, value) in listOf(
                "State" to service.state, "Memory" to size(service.memoryBytes),
                "Tasks" to (service.tasks?.toString() ?: "–"), "Restarts" to (service.restarts?.toString() ?: "–"),
            )) {
                Column(Modifier.weight(1f).background(Paint.panel, RoundedCornerShape(14.dp)).padding(vertical = 10.dp, horizontal = 4.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(label.uppercase(), style = Type.caps.copy(fontSize = 11.sp, letterSpacing = .8.sp), maxLines = 1)
                    Text(value, style = Type.name.copy(fontSize = 16.sp), maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        Quiet("View logs") {
            onDismiss()
            model.open(Screen.Logs(index, service))
        }
        if (idle(service.state)) {
            Go("Start", enabled = !model.working) { act("start", "Started") }
        } else {
            Armed("Restart", "Tap again to restart ${service.name}") { act("restart", "Restarted") }
            Armed("Stop", "Tap again to stop ${service.name}", risk = true) { act("stop", "Stopped") }
        }
    }
}

@Composable
private fun Logs(model: RemoteModel, at: Screen.Logs) {
    Column(Modifier.fillMaxSize()) {
        Box(edge.padding(top = 8.dp)) {
            Bar(at.service.name, onBack = { model.back() }) { Refresh(model.log is Load.Busy) { model.readLogs(at) } }
        }
        when (val state = model.log) {
            Load.Busy -> Stage(R.drawable.pip_investigate, "Fetching the log", modifier = Modifier.padding(top = 56.dp))
            is Load.Failed -> Stage(R.drawable.pip_facepalm, "Couldn’t read the log", state.trouble.reason, Modifier.padding(top = 56.dp))
            is Load.Ready -> if (state.value.text.isEmpty()) {
                Stage(R.drawable.pip_investigate, "No log lines yet", "This service hasn’t written anything.", Modifier.padding(top = 56.dp))
            } else {
                val scroll = rememberScrollState()
                LaunchedEffect(state.value, scroll.maxValue) { scroll.scrollTo(scroll.maxValue) }
                Column(Modifier.fillMaxSize().background(Paint.ink).verticalScroll(scroll).padding(horizontal = 20.dp, vertical = 16.dp)) {
                    state.value.error?.let { Warn(it, Modifier.padding(bottom = 12.dp)) }
                    SelectionContainer {
                        Text(state.value.text, style = Type.mono.copy(fontSize = 12.5.sp, lineHeight = 20.sp, color = Color(0xFFE6FFF5)))
                    }
                }
            }
        }
    }
}
