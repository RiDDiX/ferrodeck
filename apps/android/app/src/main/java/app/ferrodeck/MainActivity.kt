package app.ferrodeck

import android.animation.ValueAnimator
import android.app.Application
import android.app.SearchManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Typeface
import android.os.Bundle
import android.os.IBinder
import android.provider.MediaStore
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import uniffi.ferrodeck_ffi.eqCurve
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.compose.LifecycleStartEffect
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import java.util.Locale
import kotlin.math.ceil
import kotlin.math.log10
import kotlin.math.abs
import kotlin.math.roundToInt

class PlayerConnection(application: Application) : AndroidViewModel(application), ServiceConnection {
    var service by mutableStateOf<PlayerService?>(null)
        private set
    init {
        application.bindService(Intent(application, PlayerService::class.java), this, Context.BIND_AUTO_CREATE)
    }

    override fun onServiceConnected(name: ComponentName, binder: IBinder) {
        service = (binder as PlayerService.LocalBinder).service
    }
    override fun onServiceDisconnected(name: ComponentName) { service = null }
    override fun onCleared() = getApplication<Application>().unbindService(this)
}

class MainActivity : ComponentActivity() {
    override fun attachBaseContext(base: Context) = super.attachBaseContext(base.localized())

    private val player by viewModels<PlayerConnection>()

    private var callback by mutableStateOf<String?>(null)
    private var query by mutableStateOf<String?>(null)

    private fun receive(intent: Intent) {
        query = if (intent.action == MediaStore.INTENT_ACTION_MEDIA_PLAY_FROM_SEARCH)
            intent.getStringExtra(SearchManager.QUERY)?.take(256) else null
        if (intent.action == Intent.ACTION_VIEW) callback = intent.dataString
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        receive(intent)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) receive(intent)
        setContent {
            player.service?.let { service ->
                LaunchedEffect(service) { service.refreshLanguage() }
                LaunchedEffect(service, callback) {
                    callback?.let(service::completeLogin)
                    callback = null
                }
                Player(service)
                query?.let { PlaySearch(service, it) { query = null } }
            }
        }
    }
}

// Anyone can send an activity intent. Only the verified car session can play without a tap.
@Composable
private fun PlaySearch(service: PlayerService, query: String, dismiss: () -> Unit) {
    var choice by remember(query) { mutableStateOf<CarCatalog.Choice?>(null) }
    var loading by remember(query) { mutableStateOf(true) }
    LaunchedEffect(query, service, service.playlistRevision, service.queue) {
        loading = true
        choice = try {
            service.libraryRequest { CarCatalog(service.queue, lists()).search(query) }
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { null }
        loading = false
    }
    val match = choice
    AlertDialog(dismiss, title = { Text(stringResource(R.string.search)) },
        text = {
            if (loading) LinearProgressIndicator()
            else Text(match?.let { it.tracks[it.index].label() } ?: stringResource(R.string.no_results))
        },
        dismissButton = { TextButton(dismiss) { Text(stringResource(R.string.cancel)) } },
        confirmButton = {
            if (match != null && !loading) Button({
                dismiss()
                if (match.queued) service.select(match.tracks, match.index)
                else service.chooseTracks(match.tracks, match.index)
            }) { Text(stringResource(R.string.play)) }
        })
}

internal fun Modifier.description(text: String) = semantics { contentDescription = text }

private val display = Color(0xff06090a)
private val mint = Color(0xff62d2c1)

internal fun refreshDelay(focused: Boolean, deck: Boolean, spectrum: Boolean) =
    if (!focused) 1000L else if (deck || spectrum) 100L else 200L

@Composable
private fun Player(service: PlayerService) {
    var library by rememberSaveable { mutableStateOf<LibraryPage?>(null) }
    var deck by rememberSaveable { mutableStateOf(false) }
    var equalizer by rememberSaveable { mutableStateOf(false) }
    var lyrics by rememberSaveable { mutableStateOf(false) }
    var showSpectrum by rememberSaveable { mutableStateOf(false) }
    var artworkColors by rememberSaveable { mutableStateOf(true) }
    val opaque = highContrast()
    val dark = deck || isSystemInDarkTheme()
    val palette = palette(if (opaque || !artworkColors) null else service.tags?.cover)
    val accent = palette?.let { Color((if (dark) it.dark else it.light).toInt()) }
    val colors = if (dark) darkColorScheme(
        primary = accent ?: mint, onPrimary = Color(0xff06211d), background = Color(0xff10151b),
        surface = Color(0xff15191c), onBackground = if (deck) Color(0xffe3f5f1) else Color(0xfff1f4f5), onSurface = Color(0xffe3f5f1),
    ) else lightColorScheme(primary = accent ?: Color(0xff00695e), background = Color(0xfff3f5f6))
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) {
        if (it.isNotEmpty()) service.choose(it)
    }
    val open = { picker.launch(arrayOf("audio/*")) }
    val focused = LocalWindowInfo.current.isWindowFocused
    val motion = ValueAnimator.areAnimatorsEnabled()
    val analyzing = showSpectrum && motion && focused && !equalizer && !lyrics && library == null
    val interval = refreshDelay(focused, deck, analyzing)
    // Without focus the player may still be visible in split screen.
    LifecycleStartEffect(service, interval, analyzing) {
        service.analyzing = analyzing
        service.refreshMs = interval
        onStopOrDispose {
            service.analyzing = false
            service.refreshMs = 0
        }
    }
    BackHandler(enabled = deck || equalizer || lyrics) {
        if (equalizer) equalizer = false else if (lyrics) lyrics = false else deck = false
    }
    MaterialTheme(colorScheme = colors) {
        Surface(color = colors.background, contentColor = colors.onBackground) {
            Column(
                Modifier.fillMaxSize().tint(palette?.let { Color(it.tint.toInt()) } ?: mint, dark, opaque)
                    .safeDrawingPadding().padding(horizontal = 16.dp),
                horizontalAlignment = Alignment.CenterHorizontally
            ) {
                Row(Modifier.fillMaxWidth().padding(vertical = 4.dp).glass(dark, opaque)
                    .horizontalScroll(rememberScrollState()),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceEvenly) {
                    IconButton(onClick = { library = if (deck) LibraryPage.PLAYLISTS else LibraryPage.LIBRARIES },
                        modifier = Modifier.description(stringResource(R.string.library))) {
                        val ink = colors.primary
                        Canvas(Modifier.size(24.dp)) {
                            val step = size.height / 4
                            val stroke = 2.dp.toPx().roundToInt().toFloat()
                            for (i in 1..3) {
                                drawCircle(ink, stroke * .75f, Offset(size.width * .14f, i * step))
                                drawLine(ink, Offset(size.width * .31f, i * step), Offset(size.width * .94f, i * step), stroke)
                            }
                        }
                    }
                    TextButton(onClick = open) { Text(stringResource(R.string.open)) }
                    val current = service.current
                    val star = playlistStar(service, listOfNotNull(current))
                    val marks = trackMarks(service, listOfNotNull(current))
                    if (current != null) {
                        if (!current.live) star(0)
                        Heart(service, current, marks.liked.firstOrNull())
                        TextButton(onClick = { lyrics = !lyrics; equalizer = false }) {
                            Text(stringResource(if (lyrics && !equalizer) R.string.hide_lyrics else R.string.lyrics))
                        }
                    }
                    TextButton(onClick = { deck = !deck }) { Text(stringResource(if (deck) R.string.full_mode else R.string.deck_mode)) }
                    TextButton(onClick = { equalizer = !equalizer }) { Text(stringResource(if (equalizer) R.string.back else R.string.eq)) }
                    if (motion) TextButton(onClick = { showSpectrum = !showSpectrum }) {
                        Text(stringResource(if (showSpectrum) R.string.hide_spectrum else R.string.show_spectrum))
                    }
                    if (!opaque) TextButton(onClick = { artworkColors = !artworkColors }) {
                        Text(stringResource(if (artworkColors) R.string.fixed_colors else R.string.artwork_colors))
                    }
                    LanguageMenu()
                }
                library?.let { LibraryScreen(service, it) { library = null } }
                (service.error ?: service.notice)?.let { Text(it.localized(), color = colors.error) }
                BoxWithConstraints(Modifier.fillMaxWidth().weight(1f).glass(dark, opaque, deck).padding(12.dp), contentAlignment = Alignment.Center) {
                    when {
                        equalizer -> Equalizer(service)
                        lyrics && service.tags != null -> LyricsView(service)
                        service.tags == null -> {
                            if (service.loading) Text(stringResource(R.string.loading_track))
                            else Column(
                                Modifier.verticalScroll(rememberScrollState()),
                                horizontalAlignment = Alignment.CenterHorizontally
                            ) {
                                Image(painterResource(R.drawable.ic_deck), null, Modifier.size(88.dp).background(
                                    Brush.verticalGradient(listOf(Color(0xff32474b), Color(0xff152126), Color(0xff0b1014))),
                                    RoundedCornerShape(20.dp)
                                ))
                                Text(stringResource(R.string.app_name), Modifier.padding(top = 12.dp, bottom = 24.dp),
                                    style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.Bold)
                                Button(onClick = open) { Text(stringResource(R.string.choose_music)) }
                                TextButton(onClick = { library = if (deck) LibraryPage.PLAYLISTS else LibraryPage.SOURCES }) {
                                    Text(stringResource(if (deck) R.string.open_playlists else R.string.connect_sources))
                                }
                            }
                        }
                        else -> {
                            val tags = service.tags ?: return@BoxWithConstraints
                            if (maxWidth > 500.dp && maxHeight < maxWidth) {
                                val side = minOf(maxHeight, maxWidth * 0.38f, 340.dp)
                                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                                    if (side >= 104.dp) {
                                        Cover(tags, Modifier.size(side))
                                        Spacer(Modifier.width(20.dp))
                                    }
                                    Info(tags, service, deck, analyzing, Modifier.weight(1f))
                                }
                            } else {
                                val side = minOf(maxWidth, maxHeight - (if (deck) 202.dp else 132.dp)
                                    - (if (analyzing) 52.dp else 0.dp), 420.dp)
                                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                    if (side >= 104.dp) {
                                        Cover(tags, Modifier.size(side))
                                        Spacer(Modifier.height(12.dp))
                                    }
                                    Info(tags, service, deck, analyzing, Modifier.fillMaxWidth())
                                }
                            }
                        }
                    }
                }
                if (!equalizer && service.tags != null) {
                    if (service.chapters.isNotEmpty()) {
                        var chapters by remember { mutableStateOf(false) }
                        Box {
                            TextButton({ chapters = true }) { Text(stringResource(R.string.chapters)) }
                            DropdownMenu(chapters, { chapters = false }) {
                                service.chapters.forEach { chapter ->
                                    DropdownMenuItem({ Text(chapter.title) }, { chapters = false; service.seek(chapter.start) })
                                }
                            }
                        }
                    }
                    Seek(service)
                    Box(Modifier.fillMaxWidth().glass(dark, opaque).padding(top = 8.dp)) {
                        Transport(service, deck)
                    }
                    BoxWithConstraints(Modifier.fillMaxWidth()) {
                        if (maxHeight >= 48.dp && !deck) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(stringResource(R.string.sound), Modifier.padding(end = 16.dp))
                                Slider(service.volume, service::volume,
                                    Modifier.weight(1f).description(stringResource(R.string.volume)))
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Cover(tags: Tags, modifier: Modifier) {
    val image = tags.cover
    if (image != null) Image(image.asImageBitmap(), stringResource(R.string.artwork), modifier, contentScale = ContentScale.Fit)
    else Canvas(modifier.background(Color(0xff192a2c))) {
        drawRect(Color(0xffa4cec8), Offset(size.width * .2f, size.height * .3f), Size(size.width * .6f, size.height * .4f))
        for (x in listOf(.4f, .6f)) drawCircle(display, size.width * .06f, Offset(size.width * x, center.y))
    }
}

@Composable
private fun Info(tags: Tags, service: PlayerService, deck: Boolean, analyzing: Boolean, modifier: Modifier) {
    Column(modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Marquee(tags.title, 22, FontWeight.Bold)
        val secondary = if (deck) Color(0xff9db3ae) else MaterialTheme.colorScheme.onSurfaceVariant
        CompositionLocalProvider(LocalContentColor provides secondary) {
            if (tags.artist.isNotBlank()) Marquee(tags.artist, 16)
            if (tags.album.isNotBlank()) Marquee(tags.album, 14)
        }
        if (tags.details.isNotBlank()) Text(tags.details, fontSize = 12.sp, color = MaterialTheme.colorScheme.primary)
        if (deck) Readout(service)
        if (analyzing) {
            val accent = MaterialTheme.colorScheme.primary
            Canvas(Modifier.fillMaxWidth().height(48.dp)) {
                val levels = service.spectrum
                val cell = size.width / levels.size.coerceAtLeast(1)
                levels.forEachIndexed { index, value ->
                    val h = maxOf(1f, size.height * value)
                    drawRect(accent, Offset(index * cell, size.height - h), Size(cell * .72f, h))
                }
            }
        }
    }
}

@Composable
private fun Marquee(text: String, size: Int, weight: FontWeight = FontWeight.Normal) {
    if (!ValueAnimator.areAnimatorsEnabled()) {
        Text(text, fontSize = size.sp, fontWeight = weight)
        return
    }
    val scale = LocalDensity.current.density
    val focused = LocalWindowInfo.current.isWindowFocused
    var width by remember { mutableIntStateOf(0) }
    var measured by remember(text) { mutableIntStateOf(0) }
    var offset by remember(text) { mutableIntStateOf(0) }
    val overflow = (measured - width).coerceAtLeast(0)
    LaunchedEffect(text, overflow, focused, scale) {
        offset = 0
        if (!focused || overflow == 0) return@LaunchedEffect
        val step = ceil(scale).toInt()
        val period = if (30 * step / scale <= 40) 34L else 50L
        while (true) {
            delay(1500)
            val direction = if (offset == 0) step else -step
            do {
                offset = (offset + direction).coerceIn(0, overflow)
                if (offset == 0 || offset == overflow) break
                delay(period)
            } while (true)
        }
    }
    Box(Modifier.fillMaxWidth().clipToBounds().onSizeChanged { width = it.width }) {
        Text(text, Modifier.offset { IntOffset(-offset, 0) }
            .wrapContentWidth(Alignment.Start, unbounded = true).onSizeChanged { measured = it.width },
            maxLines = 1, softWrap = false, fontSize = size.sp, fontWeight = weight)
    }
}

@Composable
private fun mono(): FontFamily {
    val assets = LocalContext.current.assets
    return remember(assets) { FontFamily(Typeface.createFromAsset(assets, "B612Mono-Regular.ttf")) }
}

@Composable
private fun Readout(service: PlayerService) {
    val status = service.status ?: return
    val accent = MaterialTheme.colorScheme.primary
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(clock(status.positionSeconds), fontSize = 36.sp, fontFamily = mono())
        Spacer(Modifier.width(20.dp))
        Canvas(Modifier.weight(1f).height(24.dp)) {
            listOf(status.peakLeft, status.peakRight).forEachIndexed { row, value ->
                val level = (1 + 20 * log10(value) / 48).coerceIn(0f, 1f)
                val cell = size.width / 18
                for (i in 0 until 18) drawRect(
                    if (i >= level * 18) Color(0xff1b2625) else if (i >= 16) Color(0xffefb354) else accent,
                    Offset(cell * i, row * size.height / 2), Size(cell * .72f, size.height * .36f)
                )
            }
        }
    }
}

@Composable
private fun Seek(service: PlayerService) {
    val status = service.status ?: return
    val duration = status.durationSeconds?.takeIf { it > 0 } ?: return
    var preview by remember(service.tags) { mutableStateOf<Double?>(null) }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(clock(preview ?: status.positionSeconds), fontSize = 12.sp, fontFamily = mono())
        Slider(
            value = ((preview ?: status.positionSeconds) / duration).toFloat().coerceIn(0f, 1f),
            onValueChange = { preview = it * duration },
            onValueChangeFinished = { preview?.let(service::seek); preview = null },
            modifier = Modifier.weight(1f).description(stringResource(R.string.seek_position)),
        )
        Text(clock(duration), fontSize = 12.sp, fontFamily = mono())
    }
}

@Composable
private fun Transport(service: PlayerService, deck: Boolean) {
    val playing by remember(service) { derivedStateOf { service.status?.playing == true } }
    Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), horizontalArrangement = Arrangement.Center,
        verticalAlignment = Alignment.CenterVertically) {
        if (deck) TextButton(onClick = { service.volume((service.volume - .05f).coerceAtLeast(0f)) },
            modifier = Modifier.width(48.dp).description(stringResource(R.string.volume_down))) { Text(stringResource(R.string.decrease)) }
        Skip(true, service.hasPrevious) { service.skip(-1) }
        FilledIconButton(onClick = { if (playing) service.pause() else service.play() },
            modifier = Modifier.size(72.dp).description(stringResource(if (playing) R.string.pause else R.string.play))) {
            val ink = LocalContentColor.current
            Canvas(Modifier.size(28.dp)) {
                if (playing) {
                    drawRect(ink, Offset(size.width * .16f, 0f), Size(size.width * .23f, size.height))
                    drawRect(ink, Offset(size.width * .61f, 0f), Size(size.width * .23f, size.height))
                } else drawPath(triangle(size), ink)
            }
        }
        Skip(false, service.hasNext) { service.skip(1) }
        if (deck) TextButton(onClick = { service.volume((service.volume + .05f).coerceAtMost(1f)) },
            modifier = Modifier.width(48.dp).description(stringResource(R.string.volume_up))) { Text(stringResource(R.string.increase)) }
    }
}

private fun triangle(size: Size) = Path().apply {
    moveTo(size.width * .1f, 0f)
    lineTo(size.width * .94f, size.height / 2)
    lineTo(size.width * .1f, size.height)
    close()
}

@Composable
private fun Skip(previous: Boolean, enabled: Boolean, onClick: () -> Unit) {
    IconButton(onClick, enabled = enabled, modifier = Modifier.size(48.dp).description(
        stringResource(if (previous) R.string.previous_track else R.string.next_track))) {
        val ink = LocalContentColor.current
        Canvas(Modifier.size(20.dp)) {
            if (previous) {
                val path = Path().apply {
                    moveTo(size.width, 0f); lineTo(size.width * .12f, size.height / 2)
                    lineTo(size.width, size.height); close()
                }
                drawPath(path, ink)
            } else drawPath(triangle(size), ink)
            drawRect(ink, Offset(if (previous) 0f else size.width * .9f, 0f), Size(size.width * .1f, size.height))
        }
    }
}

@Composable
private fun Equalizer(service: PlayerService) {
    val frequencies = listOf(31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000)
    Column(Modifier.widthIn(max = 640.dp).verticalScroll(rememberScrollState())) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.equalizer), Modifier.weight(1f), fontWeight = FontWeight.Bold)
            TextButton(onClick = service::reset) { Text(stringResource(R.string.flat)) }
            Switch(checked = !service.bypass, onCheckedChange = { service.bypass(!it) },
                modifier = Modifier.description(stringResource(R.string.equalizer_enabled)))
        }
        val rate = service.status?.outputRate ?: 48000u
        val curve = remember(service.bands, service.bypass, rate) {
            eqCurve(if (service.bypass) List(10) { 0f } else service.bands, rate)
        }
        val ink = MaterialTheme.colorScheme.primary
        Canvas(Modifier.fillMaxWidth().height(80.dp).description(stringResource(R.string.response))) {
            drawLine(ink.copy(alpha = .25f), Offset(0f, center.y), Offset(size.width, center.y), 1f)
            val path = Path()
            curve.forEachIndexed { index, db ->
                val x = index * size.width / curve.lastIndex
                val y = center.y - db * (center.y - 2.dp.toPx()) / 12
                if (index == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            drawPath(path, ink, style = Stroke(width = 2.dp.toPx().roundToInt().toFloat()))
        }
        for (i in -1..9) {
            val label = when {
                i == -1 -> stringResource(R.string.preamp_short)
                frequencies[i] < 1000 -> frequencies[i].toString()
                else -> stringResource(R.string.thousands, frequencies[i] / 1000)
            }
            val value = if (i == -1) service.preamp else service.bands[i]
            val range = if (i == -1) -24f..12f else -12f..12f
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(label, Modifier.width(44.dp))
                Slider(value, { service.equalizer(i, halfDb(it)) }, Modifier.weight(1f)
                    .description(if (i == -1) stringResource(R.string.preamp) else stringResource(R.string.frequency, frequencies[i])),
                    enabled = !service.bypass, valueRange = range)
                Text(stringResource(R.string.gain, value), Modifier.width(76.dp), fontFamily = mono(), fontSize = 12.sp)
            }
        }
    }
}

internal fun halfDb(db: Float) = if (abs(db) <= .5f) 0f else (db * 2).roundToInt() / 2f
internal fun clock(seconds: Double): String {
    val total = seconds.toLong().coerceAtLeast(0)
    return if (total >= 3600) "%d:%02d:%02d".format(Locale.ROOT, total / 3600, total / 60 % 60, total % 60)
    else "%d:%02d".format(Locale.ROOT, total / 60, total % 60)
}
