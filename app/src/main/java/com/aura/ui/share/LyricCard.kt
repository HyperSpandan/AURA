package com.aura.ui.share

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.text.Layout
import android.text.StaticLayout
import android.text.TextPaint
import android.text.TextUtils
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.Article
import androidx.compose.material.icons.automirrored.rounded.FormatAlignLeft
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Download
import androidx.compose.material.icons.rounded.FormatAlignCenter
import androidx.compose.material.icons.rounded.FormatQuote
import androidx.compose.material.icons.rounded.IosShare
import androidx.compose.material.icons.rounded.RadioButtonUnchecked
import androidx.compose.material.icons.rounded.Smartphone
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.aura.data.model.Song
import com.aura.ui.components.FloatingCard
import com.aura.ui.components.SheetButton
import com.aura.ui.components.SheetTone
import com.aura.ui.components.rememberHaptics
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Layout structure for shared lyric cards; each style can be paired with any [LyricCardTheme]. */
enum class LyricCardStyle(val label: String) {
    AURA("AURA"),
    CLASSIC("Classic"),
    POSTER("Poster"),
}

/** Visual color/surface themes users can pick inside any [LyricCardStyle]. */
enum class LyricCardTheme(val label: String, val swatchColor: Int) {
    COVER("Cover", 0xFF5A4870.toInt()),
    BACKDROP("Backdrop", 0xFF121215.toInt()),
    GLASS("Glass", 0xFF3A4454.toInt()),
    MIDNIGHT("Midnight", 0xFF0C0C10.toInt()),
    LIGHT("Light", 0xFFF4F1EA.toInt()),
    VIBRANT("Vibrant", 0xFFB83B5E.toInt()),
    SERIF("Editorial", 0xFF282320.toInt()),
}

/**
 * A picture of a few lines of a song to share: the lines large on a themed
 * card styled around the cover, the AURA mark and name at the top, and the
 * cover, title and artist at the foot. As a post it's 4:5; as a story
 * it's 9:16, the size Instagram and WhatsApp stories take.
 */
object LyricCard {
    const val WIDTH = 1080
    const val HEIGHT = 1350
    const val STORY_HEIGHT = 1920
    const val MAX_LINES = 6

    fun height(story: Boolean) = if (story) STORY_HEIGHT else HEIGHT

    fun draw(
        cover: Bitmap?,
        lines: List<String>,
        title: String,
        artist: String,
        story: Boolean = false,
        theme: LyricCardTheme = LyricCardTheme.COVER,
        centered: Boolean = false,
        style: LyricCardStyle = LyricCardStyle.AURA,
    ): Bitmap {
        val w = WIDTH.toFloat()
        val h = height(story).toFloat()
        val out = Bitmap.createBitmap(WIDTH, height(story), Bitmap.Config.ARGB_8888)
        val c = Canvas(out)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        val image = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
        val square = cover?.let(ShareCard::centerSquare)
        val tone = square?.let(::averageColour) ?: Color.rgb(70, 60, 90)

        drawBackground(c, w, h, square, tone, theme, style, paint, image)

        if (style != LyricCardStyle.AURA) {
            drawHeaderLayout(c, w, h, square, lines, title, artist, story, style, theme, centered, paint, image)
            return out
        }

        val isLight = theme == LyricCardTheme.LIGHT
        val margin = if (theme == LyricCardTheme.GLASS) w * 0.095f else w * 0.075f
        val ink = if (isLight) Color.rgb(22, 22, 26) else Color.WHITE
        val soft = if (isLight) Color.argb(165, 22, 22, 26) else Color.argb(185, 255, 255, 255)
        val brandTint = if (isLight) Color.argb(220, 22, 22, 26) else Color.argb(235, 255, 255, 255)

        // The app's mark and name, top right.
        val brandH = w * 0.04f
        val brandY = margin + brandH / 2f
        ShareCard.drawBrand(c, w - margin, brandY, brandH, brandTint)

        // Subtle opening quote accent on Light and Editorial themes.
        if (theme == LyricCardTheme.SERIF || theme == LyricCardTheme.LIGHT) {
            val quotePaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
                color = if (isLight) Color.argb(120, Color.red(tone), Color.green(tone), Color.blue(tone))
                else Color.argb(160, 255, 255, 255)
                textSize = w * 0.11f
                typeface = Typeface.create(Typeface.SERIF, Typeface.BOLD)
            }
            c.drawText("“", margin - w * 0.008f, margin + w * 0.078f, quotePaint)
        }

        // At the foot: the cover, small and rounded, with the title and artist.
        val thumb = w * 0.12f
        val footTop = h - margin - thumb
        val thumbRect = RectF(margin, footTop, margin + thumb, footTop + thumb)
        if (square != null) {
            c.save()
            c.clipPath(Path().apply { addRoundRect(thumbRect, thumb * 0.16f, thumb * 0.16f, Path.Direction.CW) })
            c.drawBitmap(square, null, thumbRect, image)
            c.restore()
        }
        val textFace = if (theme == LyricCardTheme.SERIF) Typeface.create(Typeface.SERIF, Typeface.BOLD) else Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
        val titlePaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = ink; textSize = w * 0.036f; typeface = textFace }
        val artistPaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = soft; textSize = w * 0.03f }
        val textX = if (square != null) thumbRect.right + w * 0.035f else margin
        val textMax = w - textX - margin
        c.drawText(TextUtils.ellipsize(title, titlePaint, textMax, TextUtils.TruncateAt.END).toString(), textX, footTop + thumb * 0.44f, titlePaint)
        c.drawText(TextUtils.ellipsize(artist, artistPaint, textMax, TextUtils.TruncateAt.END).toString(), textX, footTop + thumb * 0.84f, artistPaint)

        // The lines, as large as fits, each its own paragraph so a wrapped line still reads as one.
        val topOffset = if (theme == LyricCardTheme.SERIF || theme == LyricCardTheme.LIGHT) h * 0.045f else h * 0.03f
        val area = RectF(margin, brandY + brandH + topOffset, w - margin, footTop - h * 0.04f)
        val linePaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = ink; typeface = textFace }
        val alignment = if (centered) Layout.Alignment.ALIGN_CENTER else Layout.Alignment.ALIGN_NORMAL
        var size = w * 0.078f
        var layouts: List<StaticLayout>
        var gap: Float
        while (true) {
            linePaint.textSize = size
            gap = size * 0.42f
            layouts = lines.map { line ->
                StaticLayout.Builder.obtain(line, 0, line.length, linePaint, area.width().toInt())
                    .setAlignment(alignment)
                    .setLineSpacing(0f, 1.04f)
                    .build()
            }
            val total = layouts.sumOf { it.height } + gap * (layouts.size - 1)
            if (total <= area.height() || size < w * 0.035f) break
            size *= 0.93f
        }
        // A post starts the lines at the top (unless centered); a story, with height to spare, centres them vertically.
        val total = layouts.sumOf { it.height } + gap * (layouts.size - 1)
        var y = if (story || centered) area.top + ((area.height() - total) / 2f).coerceAtLeast(0f) else area.top
        for (layout in layouts) {
            c.save()
            c.translate(area.left, y)
            layout.draw(c)
            c.restore()
            y += layout.height + gap
        }
        return out
    }

    private fun drawBackground(
        c: Canvas,
        w: Float,
        h: Float,
        square: Bitmap?,
        tone: Int,
        theme: LyricCardTheme,
        style: LyricCardStyle,
        paint: Paint,
        image: Paint,
    ) {
        when (theme) {
            LyricCardTheme.COVER -> {
                if (style == LyricCardStyle.AURA) {
                    paint.shader = LinearGradient(0f, 0f, 0f, h, intArrayOf(shade(tone, 0.55f), shade(tone, 0.28f), Color.rgb(14, 12, 14)), floatArrayOf(0f, 0.45f, 1f), Shader.TileMode.CLAMP)
                    c.drawRect(0f, 0f, w, h, paint)
                    paint.shader = RadialGradient(w * 0.15f, 0f, w * 0.9f, Color.argb(70, Color.red(tone), Color.green(tone), Color.blue(tone)), Color.TRANSPARENT, Shader.TileMode.CLAMP)
                    c.drawRect(0f, 0f, w, h, paint)
                } else {
                    paint.color = deepCoverTone(tone)
                    c.drawRect(0f, 0f, w, h, paint)
                }
            }
            LyricCardTheme.BACKDROP -> {
                paint.color = Color.rgb(7, 7, 9)
                c.drawRect(0f, 0f, w, h, paint)
                if (square != null) {
                    val markSize = w * 0.96f
                    val centerY = if (style == LyricCardStyle.POSTER) h * 0.68f else h * 0.54f
                    val markRect = RectF((w - markSize) / 2f, centerY - markSize / 2f, (w + markSize) / 2f, centerY + markSize / 2f)
                    image.alpha = 62
                    c.drawBitmap(square, null, markRect, image)
                    image.alpha = 255
                    paint.shader = RadialGradient(
                        w / 2f, centerY, markSize * 0.62f,
                        Color.TRANSPARENT, Color.argb(215, 7, 7, 9), Shader.TileMode.CLAMP,
                    )
                    c.drawRect(0f, 0f, w, h, paint)
                }
            }
            LyricCardTheme.GLASS -> {
                if (square != null) {
                    val blurred = ShareCard.blurred(square)
                    val side = maxOf(w, h)
                    c.drawBitmap(blurred, null, RectF((w - side) / 2f, (h - side) / 2f, (w + side) / 2f, (h + side) / 2f), image)
                } else {
                    paint.color = shade(tone, 0.35f)
                    c.drawRect(0f, 0f, w, h, paint)
                }
                paint.shader = LinearGradient(0f, 0f, 0f, h, intArrayOf(Color.argb(120, 10, 10, 14), Color.argb(175, 10, 10, 14)), null, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, w, h, paint)
                paint.shader = null
                val inset = w * 0.048f
                val card = RectF(inset, inset, w - inset, h - inset)
                val radius = w * 0.045f
                paint.color = Color.argb(115, 18, 18, 24)
                c.drawRoundRect(card, radius, radius, paint)
                paint.style = Paint.Style.STROKE
                paint.strokeWidth = 2.5f
                paint.color = Color.argb(55, 255, 255, 255)
                c.drawRoundRect(card, radius, radius, paint)
                paint.style = Paint.Style.FILL
            }
            LyricCardTheme.MIDNIGHT -> {
                paint.color = Color.rgb(8, 8, 11)
                c.drawRect(0f, 0f, w, h, paint)
                paint.shader = RadialGradient(w * 0.5f, 0f, w * 0.85f, Color.argb(48, Color.red(tone), Color.green(tone), Color.blue(tone)), Color.TRANSPARENT, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, w, h, paint)
                paint.shader = null
                val inset = w * 0.036f
                paint.style = Paint.Style.STROKE
                paint.strokeWidth = 2f
                paint.color = Color.argb(60, Color.red(tone), Color.green(tone), Color.blue(tone))
                c.drawRoundRect(RectF(inset, inset, w - inset, h - inset), w * 0.03f, w * 0.03f, paint)
                paint.style = Paint.Style.FILL
            }
            LyricCardTheme.LIGHT -> {
                paint.color = Color.rgb(245, 242, 235)
                c.drawRect(0f, 0f, w, h, paint)
                paint.shader = RadialGradient(w * 0.85f, h * 0.12f, w * 0.9f, Color.argb(38, Color.red(tone), Color.green(tone), Color.blue(tone)), Color.TRANSPARENT, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, w, h, paint)
            }
            LyricCardTheme.VIBRANT -> {
                val (c1, c2) = if (square != null) vibrantPair(square) else Color.rgb(184, 59, 94) to Color.rgb(62, 44, 128)
                paint.shader = LinearGradient(0f, 0f, w, h, intArrayOf(c1, c2), null, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, w, h, paint)
                paint.shader = LinearGradient(0f, 0f, 0f, h, intArrayOf(Color.argb(35, 0, 0, 0), Color.argb(125, 0, 0, 0)), null, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, w, h, paint)
            }
            LyricCardTheme.SERIF -> {
                paint.shader = LinearGradient(0f, 0f, 0f, h, intArrayOf(Color.rgb(34, 29, 27), Color.rgb(18, 15, 14)), null, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, w, h, paint)
                paint.shader = RadialGradient(w * 0.15f, h * 0.12f, w * 0.85f, Color.argb(46, Color.red(tone), Color.green(tone), Color.blue(tone)), Color.TRANSPARENT, Shader.TileMode.CLAMP)
                c.drawRect(0f, 0f, w, h, paint)
            }
            else -> Unit
        }
        paint.shader = null
    }

    /** Header-first card layouts: Classic (top mini header) and Poster (large top cover). */
    private fun drawHeaderLayout(
        c: Canvas,
        w: Float,
        h: Float,
        square: Bitmap?,
        lines: List<String>,
        title: String,
        artist: String,
        story: Boolean,
        style: LyricCardStyle,
        theme: LyricCardTheme,
        centered: Boolean,
        paint: Paint,
        image: Paint,
    ) {
        val isPoster = style == LyricCardStyle.POSTER
        val isLight = theme == LyricCardTheme.LIGHT
        val margin = if (theme == LyricCardTheme.GLASS) w * 0.088f else w * 0.068f
        val ink = if (isLight) Color.rgb(22, 22, 26) else Color.WHITE
        val soft = if (isLight) Color.argb(165, 22, 22, 26) else Color.argb(195, 255, 255, 255)
        val brandTint = if (isLight) Color.argb(220, 22, 22, 26) else Color.argb(235, 255, 255, 255)
        val dividerColor = if (isLight) Color.argb(42, 22, 22, 26) else Color.argb(46, 255, 255, 255)
        val textFace = if (theme == LyricCardTheme.SERIF) Typeface.create(Typeface.SERIF, Typeface.BOLD) else Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
        val dividerY: Float

        if (isPoster) {
            val coverSize = if (story) w * 0.56f else w * 0.48f
            val coverLeft = if (centered) (w - coverSize) / 2f else margin
            val coverRect = RectF(coverLeft, margin, coverLeft + coverSize, margin + coverSize)
            if (square != null) {
                c.save()
                c.clipPath(Path().apply { addRoundRect(coverRect, coverSize * 0.06f, coverSize * 0.06f, Path.Direction.CW) })
                c.drawBitmap(square, null, coverRect, image)
                c.restore()
            } else {
                paint.color = if (isLight) Color.argb(25, 0, 0, 0) else Color.argb(35, 255, 255, 255)
                c.drawRoundRect(coverRect, coverSize * 0.06f, coverSize * 0.06f, paint)
            }
            val titlePaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = ink; textSize = w * 0.044f; typeface = textFace }
            val artistPaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = soft; textSize = w * 0.035f }
            val textMax = w - margin * 2f
            val titleText = TextUtils.ellipsize(title, titlePaint, textMax, TextUtils.TruncateAt.END).toString()
            val artistText = TextUtils.ellipsize(artist, artistPaint, textMax, TextUtils.TruncateAt.END).toString()
            val titleY = coverRect.bottom + w * 0.062f
            val artistY = titleY + w * 0.048f
            if (centered) {
                c.drawText(titleText, (w - titlePaint.measureText(titleText)) / 2f, titleY, titlePaint)
                c.drawText(artistText, (w - artistPaint.measureText(artistText)) / 2f, artistY, artistPaint)
            } else {
                c.drawText(titleText, margin, titleY, titlePaint)
                c.drawText(artistText, margin, artistY, artistPaint)
            }
            dividerY = artistY + w * 0.036f
        } else {
            val thumb = w * 0.148f
            val thumbRect = RectF(margin, margin, margin + thumb, margin + thumb)
            if (square != null) {
                c.save()
                c.clipPath(Path().apply { addRoundRect(thumbRect, thumb * 0.14f, thumb * 0.14f, Path.Direction.CW) })
                c.drawBitmap(square, null, thumbRect, image)
                c.restore()
            } else {
                paint.color = if (isLight) Color.argb(25, 0, 0, 0) else Color.argb(35, 255, 255, 255)
                c.drawRoundRect(thumbRect, thumb * 0.14f, thumb * 0.14f, paint)
            }
            val titlePaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = ink; textSize = w * 0.041f; typeface = textFace }
            val artistPaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = soft; textSize = w * 0.035f }
            val textX = thumbRect.right + w * 0.035f
            val textMax = w - textX - margin
            c.drawText(TextUtils.ellipsize(title, titlePaint, textMax, TextUtils.TruncateAt.END).toString(), textX, margin + thumb * 0.42f, titlePaint)
            c.drawText(TextUtils.ellipsize(artist, artistPaint, textMax, TextUtils.TruncateAt.END).toString(), textX, margin + thumb * 0.80f, artistPaint)
            dividerY = thumbRect.bottom + w * 0.036f
        }

        // Hairline divider separating song header from lyrics.
        paint.color = dividerColor
        paint.strokeWidth = 2f
        c.drawLine(margin, dividerY, w - margin, dividerY, paint)

        // Brand mark at bottom-left.
        val brandH = w * 0.044f
        val brandY = h - margin - brandH / 2f
        ShareCard.drawBrand(c, margin + ShareCard.brandWidth(brandH), brandY, brandH, brandTint)

        val area = RectF(margin, dividerY + h * 0.035f, w - margin, brandY - brandH - h * 0.035f)
        val linePaint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = ink; typeface = textFace }
        val alignment = if (centered) Layout.Alignment.ALIGN_CENTER else Layout.Alignment.ALIGN_NORMAL
        var size = if (isPoster) w * 0.064f else w * 0.074f
        var layouts: List<StaticLayout>
        var gap: Float
        while (true) {
            linePaint.textSize = size
            gap = size * 0.42f
            layouts = lines.map { line ->
                StaticLayout.Builder.obtain(line, 0, line.length, linePaint, area.width().toInt())
                    .setAlignment(alignment)
                    .setLineSpacing(0f, 1.04f)
                    .build()
            }
            val total = layouts.sumOf { it.height } + gap * (layouts.size - 1)
            if (total <= area.height() || size < w * 0.032f) break
            size *= 0.93f
        }
        val total = layouts.sumOf { it.height } + gap * (layouts.size - 1)
        var y = if (isPoster && !story && !centered) area.top else area.top + ((area.height() - total) / 2f).coerceAtLeast(0f)
        for (layout in layouts) {
            c.save()
            c.translate(area.left, y)
            layout.draw(c)
            c.restore()
            y += layout.height + gap
        }
    }

    private fun deepCoverTone(colour: Int): Int {
        val hsv = FloatArray(3)
        Color.colorToHSV(colour, hsv)
        hsv[1] = hsv[1].coerceIn(0.28f, 0.72f)
        hsv[2] = hsv[2].coerceIn(0.14f, 0.24f)
        return Color.HSVToColor(hsv)
    }

    /** Samples two distinct, boosted tones from opposite regions of [b] for vibrant gradients. */
    private fun vibrantPair(b: Bitmap): Pair<Int, Int> {
        val tiny = Bitmap.createScaledBitmap(b, 4, 4, true)
        val top = boost(tiny.getPixel(0, 0))
        val bottom = boost(tiny.getPixel(3, 3))
        return top to if (top == bottom) shade(top, 0.45f) else bottom
    }

    private fun boost(colour: Int): Int {
        val hsv = FloatArray(3)
        Color.colorToHSV(colour, hsv)
        hsv[1] = (hsv[1] * 1.25f).coerceIn(0.45f, 0.92f)
        hsv[2] = hsv[2].coerceIn(0.38f, 0.78f)
        return Color.HSVToColor(hsv)
    }

    /** The cover's overall colour, from a tiny copy of it. */
    internal fun averageColour(b: Bitmap): Int {
        val tiny = Bitmap.createScaledBitmap(b, 8, 8, true)
        var r = 0; var g = 0; var bl = 0
        for (x in 0 until 8) for (y in 0 until 8) {
            val p = tiny.getPixel(x, y)
            r += Color.red(p); g += Color.green(p); bl += Color.blue(p)
        }
        return Color.rgb(r / 64, g / 64, bl / 64)
    }

    private fun shade(colour: Int, by: Float): Int =
        Color.rgb((Color.red(colour) * by).toInt().coerceIn(0, 255), (Color.green(colour) * by).toInt().coerceIn(0, 255), (Color.blue(colour) * by).toInt().coerceIn(0, 255))
}

/**
 * Shares lines of a song as a lyric card. With [pickable], tap up to
 * [LyricCard.MAX_LINES] of [lines] first (starting from [startAt]); without,
 * [lines] are already the chosen ones. Then see the card, switch it to a
 * story, save it, or share it. Only the picture goes out, no text with it.
 */
@Composable
fun LyricCardSheet(song: Song, lines: List<String>, startAt: Int, onDismiss: () -> Unit, pickable: Boolean = true) {
    val context = LocalContext.current
    val haptics = rememberHaptics()
    val scope = rememberCoroutineScope()
    val picked = remember {
        mutableStateListOf<Int>().apply {
            if (!pickable) addAll(lines.indices.take(LyricCard.MAX_LINES))
            else if (startAt in lines.indices) add(startAt)
        }
    }
    var story by remember { mutableStateOf(false) }
    var style by remember { mutableStateOf(LyricCardStyle.AURA) }
    var theme by remember { mutableStateOf(LyricCardTheme.COVER) }
    var centered by remember { mutableStateOf(false) }
    // This song's cover, and whether looking for it is over; the card waits
    // for it, so it never goes out with another song's picture.
    var cover by remember(song.videoId) { mutableStateOf<Bitmap?>(null) }
    var coverDone by remember(song.videoId) { mutableStateOf(false) }
    var preview by remember { mutableStateOf<Bitmap?>(null) }
    LaunchedEffect(song.videoId, song.thumbnailUrl) {
        cover = null
        coverDone = false
        cover = kotlinx.coroutines.withTimeoutOrNull(8_000) { runCatching { ShareCard.loadImage(context, song.thumbnailUrl, 720) }.getOrNull() }
        coverDone = true
    }
    val chosen = picked.sorted().map { lines[it] }
    LaunchedEffect(chosen, story, style, theme, centered, cover, coverDone) {
        preview = if (chosen.isEmpty() || !coverDone) null else withContext(Dispatchers.Default) {
            LyricCard.draw(cover, chosen, song.title, song.artist, story, theme, centered, style)
        }
    }
    val list = rememberLazyListState()
    // Open on the line being sung, a little way down so the lines before it show too.
    LaunchedEffect(Unit) { if (pickable && startAt > 0) list.scrollToItem((startAt - 2).coerceAtLeast(0)) }
    val fileName = "AURA-lyrics-${song.videoId}-${style.name.lowercase()}-${theme.name.lowercase()}${if (story) "-story" else ""}.png"
    FloatingCard(
        onDismiss = onDismiss,
        title = "Share lyrics",
        icon = Icons.Rounded.FormatQuote,
        subtitle = when {
            !pickable -> "The lines you picked, laid out on a card with the cover."
            picked.isEmpty() -> "Tap the lines to put on the card"
            else -> "${picked.size} of ${LyricCard.MAX_LINES} lines picked"
        },
        startExpanded = !pickable,
        actions = {
            SheetButton(
                "Save",
                icon = Icons.Rounded.Download,
                enabled = preview != null,
                modifier = Modifier.weight(1f),
                onClick = {
                    val card = preview ?: return@SheetButton
                    haptics.press()
                    scope.launch {
                        val saved = runCatching { ShareCard.saveImage(context, card, fileName) }.isSuccess
                        if (saved) com.aura.data.Pills.done("Saved to Pictures/AURA", context) else com.aura.data.Pills.error("Couldn't save the card", context)
                    }
                },
            )
            SheetButton(
                "Share",
                icon = Icons.Rounded.IosShare,
                tone = SheetTone.Primary,
                enabled = preview != null,
                modifier = Modifier.weight(1f),
                onClick = {
                    val card = preview ?: return@SheetButton
                    haptics.press()
                    // The picture alone: apps that take text as well would paste the lines under it.
                    scope.launch { ShareCard.sendImage(context, card, fileName, text = null, label = song.title) }
                },
            )
        },
    ) {
        // The card as it will look; constrain height so Story (9:16) doesn't squish the controls below.
        val ratio by animateFloatAsState(LyricCard.WIDTH / LyricCard.height(story).toFloat(), label = "cardRatio")
        Box(Modifier.fillMaxWidth().padding(vertical = 4.dp), contentAlignment = Alignment.Center) {
            val p = preview
            val frame = Modifier
                .height(if (pickable) 185.dp else 245.dp)
                .aspectRatio(ratio, matchHeightConstraintsFirst = true)
                .clip(RoundedCornerShape(18.dp))
            if (p != null) {
                Image(p.asImageBitmap(), "Lyric card", frame, contentScale = androidx.compose.ui.layout.ContentScale.Crop)
            } else {
                Box(frame.background(MaterialTheme.colorScheme.surfaceContainerHighest), contentAlignment = Alignment.Center) {
                    Icon(Icons.Rounded.FormatQuote, null, Modifier.size(28.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
        Row(
            Modifier.fillMaxWidth().padding(vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            for (item in LyricCardStyle.entries) {
                val selected = item == style
                val chipBg by animateColorAsState(
                    if (selected) MaterialTheme.colorScheme.primary.copy(alpha = 0.22f)
                    else MaterialTheme.colorScheme.surfaceContainerHigh,
                    label = "styleChip",
                )
                Box(
                    Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(14.dp))
                        .background(chipBg)
                        .border(
                            BorderStroke(
                                1.dp,
                                if (selected) MaterialTheme.colorScheme.primary
                                else MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.45f),
                            ),
                            RoundedCornerShape(14.dp),
                        )
                        .clickable {
                            haptics.tick()
                            style = item
                        }
                        .padding(vertical = 8.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        item.label,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        color = if (selected) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
        LazyRow(
            Modifier.fillMaxWidth().padding(vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            items(LyricCardTheme.entries) { item ->
                val selected = item == theme
                val chipBg by animateColorAsState(
                    if (selected) MaterialTheme.colorScheme.primary.copy(alpha = 0.22f)
                    else MaterialTheme.colorScheme.surfaceContainerHigh,
                    label = "themeChip",
                )
                Row(
                    Modifier
                        .clip(RoundedCornerShape(50))
                        .background(chipBg)
                        .border(
                            BorderStroke(
                                1.dp,
                                if (selected) MaterialTheme.colorScheme.primary
                                else MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.45f),
                            ),
                            RoundedCornerShape(50),
                        )
                        .clickable {
                            haptics.tick()
                            theme = item
                        }
                        .padding(horizontal = 12.dp, vertical = 7.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    Box(
                        Modifier
                            .size(14.dp)
                            .clip(CircleShape)
                            .background(androidx.compose.ui.graphics.Color(item.swatchColor))
                            .border(1.dp, androidx.compose.ui.graphics.Color.White.copy(alpha = 0.35f), CircleShape),
                    )
                    Text(
                        item.label,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        color = if (selected) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
        Row(
            Modifier.fillMaxWidth().padding(vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            @Composable
            fun OptionPill(
                label: String,
                icon: androidx.compose.ui.graphics.vector.ImageVector,
                active: Boolean,
                modifier: Modifier = Modifier,
                onClick: () -> Unit,
            ) {
                val bg by animateColorAsState(
                    if (active) MaterialTheme.colorScheme.primary.copy(alpha = 0.22f)
                    else MaterialTheme.colorScheme.surfaceContainerHigh,
                    label = "optionPill",
                )
                Row(
                    modifier
                        .height(40.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(bg)
                        .border(
                            BorderStroke(
                                1.dp,
                                if (active) MaterialTheme.colorScheme.primary
                                else MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.45f),
                            ),
                            RoundedCornerShape(14.dp),
                        )
                        .clickable(onClick = onClick)
                        .padding(horizontal = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.Center,
                ) {
                    Icon(
                        icon,
                        null,
                        Modifier.size(16.dp),
                        tint = if (active) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Spacer(Modifier.width(7.dp))
                    Text(
                        label,
                        maxLines = 1,
                        softWrap = false,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                        color = if (active) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            OptionPill(
                if (story) "Story (9:16)" else "Card (4:5)",
                icon = if (story) Icons.Rounded.Smartphone else Icons.AutoMirrored.Rounded.Article,
                active = story,
                modifier = Modifier.weight(1f),
                onClick = { haptics.tick(); story = !story },
            )
            OptionPill(
                if (centered) "Center" else "Left",
                icon = if (centered) Icons.Rounded.FormatAlignCenter else Icons.AutoMirrored.Rounded.FormatAlignLeft,
                active = centered,
                modifier = Modifier.weight(1f),
                onClick = { haptics.tick(); centered = !centered },
            )
        }
        if (pickable) {
            LazyColumn(Modifier.weight(1f, fill = false).padding(top = 4.dp), state = list) {
                itemsIndexed(lines) { i, line ->
                    val on = i in picked
                    val full = !on && picked.size >= LyricCard.MAX_LINES
                    val bg by animateColorAsState(if (on) MaterialTheme.colorScheme.primary.copy(alpha = 0.18f) else androidx.compose.ui.graphics.Color.Transparent, label = "pick")
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .padding(vertical = 2.dp)
                            .clip(RoundedCornerShape(14.dp))
                            .background(bg)
                            .clickable(enabled = !full) {
                                haptics.tick()
                                if (on) picked.remove(i) else picked.add(i)
                            }
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            if (on) Icons.Rounded.CheckCircle else Icons.Rounded.RadioButtonUnchecked,
                            if (on) "Picked" else "Not picked",
                            Modifier.size(22.dp),
                            tint = if (on) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = if (full) 0.35f else 0.8f),
                        )
                        Spacer(Modifier.width(12.dp))
                        Text(
                            line,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal,
                            color = when {
                                on -> MaterialTheme.colorScheme.onSurface
                                full -> MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.45f)
                                else -> MaterialTheme.colorScheme.onSurfaceVariant
                            },
                        )
                    }
                }
            }
        } else {
            Spacer(Modifier.height(4.dp))
        }
    }
}
