package wiki.locker.remote

import androidx.annotation.DrawableRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay

private val pill = RoundedCornerShape(27.dp)

@Composable
fun Bar(title: String, onBack: (() -> Unit)? = null, logo: Boolean = false, actions: @Composable RowScope.() -> Unit = {}) {
    Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        if (onBack != null) IconTap(Glyph.back, "Back", onBack)
        if (logo) Image(painterResource(R.drawable.peek), null, Modifier.padding(start = 12.dp, end = 10.dp).size(34.dp))
        Text(
            title, Modifier.weight(1f).padding(start = if (onBack != null) 4.dp else 0.dp).semantics { heading() },
            style = Type.title, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        actions()
    }
}

@Composable
fun IconTap(icon: ImageVector, label: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Box(modifier.size(48.dp).clip(CircleShape).clickable(role = Role.Button, onClickLabel = label, onClick = onClick), Alignment.Center) {
        Icon(icon, label, tint = Paint.ink)
    }
}

/** Pip has the floor: empty, waiting and failed states. */
@Composable
fun Stage(
    @DrawableRes pose: Int, title: String, text: String? = null, modifier: Modifier = Modifier,
    small: Boolean = false, more: @Composable ColumnScope.() -> Unit = {},
) {
    // Screens with a form keep Pip small so the fields stay above the keyboard.
    val ring = if (small) 132.dp else 216.dp
    Column(
        modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = if (small) 4.dp else 18.dp),
        Arrangement.spacedBy(10.dp), Alignment.CenterHorizontally,
    ) {
        Box(Modifier.size(ring).background(Paint.mint.copy(alpha = .14f), CircleShape), Alignment.Center) {
            Box(Modifier.size(ring * .68f).background(Paint.mint.copy(alpha = .32f), CircleShape))
            Image(painterResource(pose), null, Modifier.size(ring * .82f))
        }
        Text(title, Modifier.padding(top = 4.dp).semantics { heading() }, style = Type.title.copy(fontSize = 24.sp), textAlign = TextAlign.Center)
        if (text != null) Text(text, style = Type.soft, textAlign = TextAlign.Center)
        more()
    }
}

@Composable
private fun Pill(text: String, back: Color, front: Color, enabled: Boolean, onClick: () -> Unit, modifier: Modifier, icon: ImageVector?) {
    Row(
        modifier.fillMaxWidth().heightIn(min = 54.dp).alpha(if (enabled) 1f else .5f).clip(pill).background(back)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick).padding(horizontal = 22.dp),
        Arrangement.Center, Alignment.CenterVertically,
    ) {
        if (icon != null) {
            Icon(icon, null, tint = front)
            Spacer(Modifier.width(10.dp))
        }
        Text(text, style = Type.label.copy(fontSize = 17.sp, color = front), textAlign = TextAlign.Center)
    }
}

@Composable
fun Go(text: String, modifier: Modifier = Modifier, enabled: Boolean = true, icon: ImageVector? = null, onClick: () -> Unit) =
    Pill(text, Paint.ink, Paint.ivory, enabled, onClick, modifier, icon)

@Composable
fun Quiet(text: String, modifier: Modifier = Modifier, risk: Boolean = false, icon: ImageVector? = null, onClick: () -> Unit) =
    Pill(text, if (risk) Paint.dangerSoft else Paint.panel, if (risk) Paint.danger else Paint.ink, true, onClick, modifier, icon)

/** Destructive actions take two taps: the first one arms the button for a moment. */
@Composable
fun Armed(label: String, confirm: String, risk: Boolean = false, plain: Boolean = false, modifier: Modifier = Modifier, onConfirm: () -> Unit) {
    var armed by remember(label) { mutableStateOf(false) }
    if (armed) LaunchedEffect(Unit) {
        delay(3200)
        armed = false
    }
    if (armed) Pill(confirm, Paint.danger, Color.White, true, { armed = false; onConfirm() }, modifier, null)
    else if (plain) Pill(label, Color.Transparent, Paint.danger, true, { armed = true }, modifier, null)
    else Quiet(label, modifier, risk) { armed = true }
}

/** A value to read back or copy exactly: fingerprints, keys, commands. */
@Composable
fun Print(label: String, value: String, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxWidth().background(Paint.ink, RoundedCornerShape(16.dp)).padding(horizontal = 16.dp, vertical = 14.dp)) {
        Text(label.uppercase(), style = Type.mono.copy(fontSize = 11.sp, color = Color(0xFF8FC9B6)))
        SelectionContainer { Text(value, style = Type.mono.copy(fontSize = 14.sp, lineHeight = 22.sp, color = Paint.onInk)) }
    }
}

@Composable
fun Warn(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier.fillMaxWidth().background(Paint.warn, RoundedCornerShape(16.dp)).border(1.5.dp, Paint.amber, RoundedCornerShape(16.dp))
            .padding(horizontal = 16.dp, vertical = 12.dp),
        style = Type.body.copy(fontSize = 15.sp, lineHeight = 22.sp, color = Color(0xFF4A3400)),
    )
}

/** Marks the sample machine the app carries, wherever it is named. */
@Composable
fun DemoTag(modifier: Modifier = Modifier) {
    Text(
        "DEMO", modifier.background(Paint.mint, RoundedCornerShape(8.dp)).padding(horizontal = 8.dp, vertical = 2.dp),
        style = Type.caps.copy(fontSize = 11.sp, lineHeight = 16.sp, color = Paint.ink), maxLines = 1,
    )
}

/** Says that what is shown is sample data. Every screen of the demo machine carries one. */
@Composable
fun DemoNote(text: String, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(16.dp)
    Row(
        modifier.fillMaxWidth().background(Paint.mint.copy(alpha = .22f), shape).border(1.5.dp, Paint.mint, shape)
            .padding(horizontal = 14.dp, vertical = 10.dp),
        Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
    ) {
        DemoTag()
        Text(text, style = Type.small.copy(color = Paint.ink))
    }
}

fun size(bytes: ULong?): String = when {
    bytes == null -> "–"
    bytes < 1048576u -> "${(bytes.toDouble() / 1024).toInt()} KB"
    bytes < 1073741824u -> if (bytes < 10485760u) "%.1f MB".format(bytes.toDouble() / 1048576) else "${(bytes.toDouble() / 1048576).toInt()} MB"
    else -> "%.1f GB".format(bytes.toDouble() / 1073741824)
}
