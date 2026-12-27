package wiki.locker.remote

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** The same paper, ink and type as Locker Desktop. */
object Paint {
    val ink = Color(0xFF082D39)
    val text = Color(0xFF111F2A)
    val soft = Color(0xFF4D6068)
    val dot = Color(0xFF13851D)
    val mint = Color(0xFF62E4B2)
    val amber = Color(0xFFFFBE44)
    val rule = Color(0xFFCFE0D8)
    val paper = Color(0xFFFCF9F5)
    val panel = Color(0xFFEEF7EC)
    val card = Color(0xFFFFFEFA)
    val ivory = Color(0xFFFFFEF5)
    val danger = Color(0xFFA3341F)
    val dangerSoft = Color(0xFFFBEEE8)
    val warn = Color(0xFFFFF3D6)
    val onInk = Color(0xFFD9FFF0)
}

@OptIn(ExperimentalTextApi::class)
private fun cut(font: Int, weight: Int) =
    Font(font, FontWeight(weight), variationSettings = FontVariation.Settings(FontVariation.weight(weight)))

val Body = FontFamily(cut(R.font.dm_sans, 500), cut(R.font.dm_sans, 700))
val Round = FontFamily(cut(R.font.fredoka, 700))
val Mono = FontFamily(cut(R.font.jetbrains_mono, 500))

object Type {
    val body = TextStyle(fontFamily = Body, fontWeight = FontWeight(500), fontSize = 17.sp, lineHeight = 25.sp, color = Paint.text)
    val soft = body.copy(color = Paint.soft)
    val small = soft.copy(fontSize = 14.sp, lineHeight = 20.sp)
    val label = body.copy(fontWeight = FontWeight(700), fontSize = 15.sp, color = Paint.ink)
    val title = TextStyle(fontFamily = Round, fontWeight = FontWeight(700), fontSize = 22.sp, lineHeight = 27.sp, color = Paint.ink)
    val name = title.copy(fontSize = 19.sp, lineHeight = 24.sp)
    val mono = TextStyle(fontFamily = Mono, fontWeight = FontWeight(500), fontSize = 13.sp, lineHeight = 20.sp, color = Paint.soft)
    val caps = body.copy(fontWeight = FontWeight(700), fontSize = 12.sp, letterSpacing = 1.1.sp, color = Paint.soft)
}

/** Line icons, on a 24 unit grid. */
object Glyph {
    private fun line(path: String) = ImageVector.Builder(defaultWidth = 24.dp, defaultHeight = 24.dp, viewportWidth = 24f, viewportHeight = 24f)
        .addPath(
            pathData = addPathNodes(path), stroke = SolidColor(Color.Black), strokeLineWidth = 2f,
            strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round,
        ).build()

    val back = line("M15 5l-7 7 7 7")
    val next = line("M9 5l7 7-7 7")
    val plus = line("M12 5v14M5 12h14")
    val turn = line("M20 12a8 8 0 1 1-2.6-5.9M20 4v5h-5")
    val key = line("M12 15a4 4 0 1 1-8 0 4 4 0 0 1 8 0zM10.8 12.2L20 3M17 6l3 3M14 9l2 2")
    val copy = line("M9 9h10v11H9zM5 15V4h10")
}

@Composable
fun LockerTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = lightColorScheme(
            primary = Paint.ink, onPrimary = Paint.ivory, background = Paint.paper, onBackground = Paint.text,
            surface = Paint.paper, onSurface = Paint.text, surfaceVariant = Paint.panel, onSurfaceVariant = Paint.soft,
            outline = Paint.rule, error = Paint.danger, inverseSurface = Paint.ink, inverseOnSurface = Paint.ivory,
        ),
        // Material parts pick their own colour: a bar or a sheet may be dark.
        typography = Typography(
            bodyLarge = Type.body.copy(color = Color.Unspecified), bodyMedium = Type.body.copy(color = Color.Unspecified),
            titleLarge = Type.title.copy(color = Color.Unspecified), labelLarge = Type.label.copy(color = Color.Unspecified),
        ),
        content = content,
    )
}
