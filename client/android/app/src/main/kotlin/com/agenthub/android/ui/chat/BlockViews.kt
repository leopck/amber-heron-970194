package com.agenthub.android.ui.chat

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.agenthub.kit.CoreApi
import com.agenthub.kit.model.Block
import com.agenthub.kit.model.Inline
import com.agenthub.kit.model.TextStyle as HubStyle
import com.agenthub.kit.model.TokenKind

/** One Markdown block: one row of the chat list. Styled text is built once per block content. */
@Composable
fun BlockView(core: CoreApi, block: Block, questionInteractive: Boolean, onAnswer: (String) -> Unit) {
    when (block) {
        is Block.Paragraph -> InlineText(block.text, MaterialTheme.typography.bodyLarge)
        is Block.Heading -> InlineText(
            block.text,
            when (block.level) {
                1 -> MaterialTheme.typography.headlineSmall
                2 -> MaterialTheme.typography.titleLarge
                else -> MaterialTheme.typography.titleMedium
            },
        )
        is Block.Code -> CodeView(block)
        is Block.Bullets -> Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            val start = block.start
            block.items.forEachIndexed { index, item ->
                Row {
                    val marker = when {
                        item.task == true -> "☑"
                        item.task == false -> "☐"
                        start != null -> "${start + index}."
                        else -> "•"
                    }
                    Text(marker, Modifier.width(28.dp), style = MaterialTheme.typography.bodyLarge)
                    Column(Modifier.weight(1f)) { item.blocks.forEach { BlockView(core, it, questionInteractive, onAnswer) } }
                }
            }
        }
        is Block.Quote -> {
            val bar = MaterialTheme.colorScheme.outline
            // The bar is drawn rather than laid out: a quote may hold a picture, which cannot be measured twice.
            Column(Modifier.drawBehind { drawRect(bar, size = Size(3.dp.toPx(), size.height)) }.padding(start = 12.dp)) {
                block.blocks.forEach { BlockView(core, it, questionInteractive, onAnswer) }
            }
        }
        is Block.Table -> TableView(block)
        is Block.Image -> RemoteImage(core, block.url, block.alt)
        Block.Rule -> HorizontalDivider(Modifier.padding(vertical = 8.dp))
        is Block.Question -> QuestionCard(block, questionInteractive, onAnswer)
    }
}

@Composable
private fun InlineText(inline: Inline, style: TextStyle) {
    val linkColor = MaterialTheme.colorScheme.primary
    val codeBackground = MaterialTheme.colorScheme.surfaceVariant
    val text = remember(inline, linkColor) { styled(inline, linkColor, codeBackground) }
    Text(text, style = style)
}

/** Kit's style ranges as an AnnotatedString; links open in the browser. */
private fun styled(inline: Inline, linkColor: Color, codeBackground: Color): AnnotatedString = buildAnnotatedString {
    append(inline.text)
    for (span in inline.spans) {
        val start = span.start.coerceIn(0, inline.text.length)
        val end = span.end.coerceIn(start, inline.text.length)
        if (start == end) continue
        addStyle(
            SpanStyle(
                fontWeight = if (HubStyle.Bold in span.style) FontWeight.Bold else null,
                fontStyle = if (HubStyle.Italic in span.style) FontStyle.Italic else null,
                textDecoration = when {
                    HubStyle.Strike in span.style -> TextDecoration.LineThrough
                    HubStyle.Link in span.style -> TextDecoration.Underline
                    else -> null
                },
                fontFamily = if (HubStyle.Code in span.style) FontFamily.Monospace else null,
                background = if (HubStyle.Code in span.style) codeBackground else Color.Unspecified,
                color = if (HubStyle.Link in span.style) linkColor else Color.Unspecified,
            ),
            start, end,
        )
        val url = span.link?.let(inline.links::getOrNull)
        if (url != null && (url.startsWith("https://") || url.startsWith("http://"))) addLink(LinkAnnotation.Url(url), start, end)
    }
}

@Composable
private fun CodeView(code: Block.Code) {
    val text = remember(code) {
        buildAnnotatedString {
            append(code.text)
            for (token in code.tokens) {
                val start = token.start.coerceIn(0, code.text.length)
                val end = token.end.coerceIn(start, code.text.length)
                addStyle(SpanStyle(color = tokenColor(token.kind)), start, end)
            }
        }
    }
    Column(
        Modifier.fillMaxWidth().background(Color(0xFF1E1E24), RoundedCornerShape(8.dp)).padding(12.dp),
    ) {
        code.lang?.let { Text(it, color = Color(0xFF9AA0AA), style = MaterialTheme.typography.labelSmall) }
        Text(
            text,
            Modifier.horizontalScroll(rememberScrollState()),
            color = Color(0xFFE6E6E6),
            style = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
            softWrap = false,
        )
    }
}

private fun tokenColor(kind: TokenKind): Color = when (kind) {
    TokenKind.Keyword -> Color(0xFFC792EA)
    TokenKind.Type -> Color(0xFFFFCB6B)
    TokenKind.String -> Color(0xFFC3E88D)
    TokenKind.Number, TokenKind.Constant -> Color(0xFFF78C6C)
    TokenKind.Comment -> Color(0xFF6A737D)
    TokenKind.Function -> Color(0xFF82AAFF)
    TokenKind.Attribute -> Color(0xFF89DDFF)
    TokenKind.Inserted -> Color(0xFF85E89D)
    TokenKind.Deleted -> Color(0xFFF97583)
}

@Composable
private fun TableView(table: Block.Table) {
    Column(Modifier.horizontalScroll(rememberScrollState()).border(1.dp, MaterialTheme.colorScheme.outlineVariant)) {
        val rows = listOfNotNull(table.header) + table.rows
        rows.forEachIndexed { index, row ->
            Row {
                row.forEach { cell ->
                    Column(Modifier.width(140.dp).padding(8.dp)) {
                        InlineText(cell, if (index == 0 && table.header != null) MaterialTheme.typography.labelLarge else MaterialTheme.typography.bodyMedium)
                    }
                }
            }
            HorizontalDivider()
        }
    }
}

/** An agent's question. Only the newest finished turn's card can be answered; the answer is sent as the next message. */
@Composable
private fun QuestionCard(question: Block.Question, interactive: Boolean, onAnswer: (String) -> Unit) {
    Column(
        Modifier.fillMaxWidth().border(1.dp, MaterialTheme.colorScheme.primary, RoundedCornerShape(12.dp)).padding(12.dp).testTag("question"),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text("The agent is asking you", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
        Text(question.question, style = MaterialTheme.typography.titleSmall)
        for (option in question.options) {
            OutlinedButton(onClick = { onAnswer(option) }, enabled = interactive, modifier = Modifier.fillMaxWidth()) { Text(option) }
        }
        OwnAnswer(interactive, onAnswer)
    }
}

/** An answer in the person's own words, as on the website: sent as the next message, like an option. */
@Composable
private fun OwnAnswer(interactive: Boolean, onAnswer: (String) -> Unit) {
    var text by rememberSaveable { mutableStateOf("") }
    fun submit() {
        val answer = text.trim()
        if (answer.isEmpty()) return
        text = ""
        onAnswer(answer)
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        OutlinedTextField(
            text, { text = it }, Modifier.weight(1f).testTag("question-input"),
            enabled = interactive,
            placeholder = { Text("Type your answer…", maxLines = 1, overflow = TextOverflow.Ellipsis) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
            keyboardActions = KeyboardActions(onSend = { submit() }),
        )
        Button(onClick = ::submit, enabled = interactive && text.isNotBlank(), modifier = Modifier.testTag("question-answer")) { Text("Answer") }
    }
}
