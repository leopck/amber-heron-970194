package com.agenthub.android.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

// The web app's palette (web/src/styles.css), so AgentHub looks the same everywhere rather than taking the
// wallpaper's colours. Filled buttons use --accent-2 with white text there; panels are --panel on a --bg page.

private val Light = lightColorScheme(
    primary = Color(0xFF5241E0),
    onPrimary = Color.White,
    primaryContainer = Color(0xFFF0EEFE),
    onPrimaryContainer = Color(0xFF5241E0),
    secondary = Color(0xFF6552F5),
    onSecondary = Color.White,
    secondaryContainer = Color(0xFFEEF0F5),
    onSecondaryContainer = Color(0xFF171923),
    background = Color(0xFFF6F7FB),
    onBackground = Color(0xFF171923),
    surface = Color(0xFFF6F7FB),
    onSurface = Color(0xFF171923),
    surfaceVariant = Color(0xFFEEF0F5),
    onSurfaceVariant = Color(0xFF3F4555),
    surfaceContainerLowest = Color.White,
    surfaceContainerLow = Color.White,
    surfaceContainer = Color(0xFFF7F8FB),
    surfaceContainerHigh = Color(0xFFEEF0F5),
    surfaceContainerHighest = Color(0xFFE3E6EE),
    outline = Color(0xFFD3D8E3),
    outlineVariant = Color(0xFFE3E6EE),
    // --err is pale on white; this is the same red, dark enough to read as text.
    error = Color(0xFFD13B3B),
    onError = Color.White,
)

private val Dark = darkColorScheme(
    primary = Color(0xFF6D5DFC),
    onPrimary = Color.White,
    primaryContainer = Color(0xFF231F45),
    onPrimaryContainer = Color(0xFFCFC8FF),
    secondary = Color(0xFF8B7BFF),
    onSecondary = Color(0xFF0B0C10),
    secondaryContainer = Color(0xFF1F232D),
    onSecondaryContainer = Color(0xFFE9EAF0),
    background = Color(0xFF0B0C10),
    onBackground = Color(0xFFE9EAF0),
    surface = Color(0xFF0B0C10),
    onSurface = Color(0xFFE9EAF0),
    surfaceVariant = Color(0xFF1F232D),
    onSurfaceVariant = Color(0xFFB4B8C5),
    surfaceContainerLowest = Color(0xFF0F1116),
    surfaceContainerLow = Color(0xFF14161D),
    surfaceContainer = Color(0xFF191C24),
    surfaceContainerHigh = Color(0xFF1F232D),
    surfaceContainerHighest = Color(0xFF252933),
    outline = Color(0xFF313643),
    outlineVariant = Color(0xFF252933),
    error = Color(0xFFF87171),
    onError = Color(0xFF0B0C10),
)

@Composable
fun AgentHubTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = if (isSystemInDarkTheme()) Dark else Light, content = content)
}
