package com.agenthub.android.core

import com.agenthub.core.MdAlign
import com.agenthub.core.MdBlock
import com.agenthub.core.MdInline
import com.agenthub.core.MdListItem
import com.agenthub.core.MdTokenKind
import com.agenthub.kit.Utf8Offsets
import com.agenthub.kit.model.Align
import com.agenthub.kit.model.Block
import com.agenthub.kit.model.Inline
import com.agenthub.kit.model.ListItem
import com.agenthub.kit.model.Span
import com.agenthub.kit.model.TextStyle
import com.agenthub.kit.model.Token
import com.agenthub.kit.model.TokenKind

/** The core's Markdown rows as kit blocks, with byte offsets turned into Kotlin string offsets once, here. */
internal object Markdown {
    fun toKit(block: MdBlock): Block = when (block) {
        is MdBlock.Paragraph -> Block.Paragraph(inline(block.text))
        is MdBlock.Heading -> Block.Heading(block.level.toInt(), inline(block.text))
        is MdBlock.Code -> {
            val offsets = Utf8Offsets(block.text)
            Block.Code(
                block.lang, block.text,
                block.tokens.map { Token(offsets.toUtf16(it.start.toInt()), offsets.toUtf16(it.end.toInt()), tokenKind(it.kind)) },
                block.firstLine.toInt(),
            )
        }
        is MdBlock.List -> Block.Bullets(block.start?.toLong(), block.items.map(::item))
        is MdBlock.Quote -> Block.Quote(block.blocks.map(::toKit))
        is MdBlock.Table -> Block.Table(block.align.map(::align), block.header?.map(::inline), block.rows.map { row -> row.map(::inline) })
        is MdBlock.Image -> Block.Image(block.url, block.alt, block.title)
        MdBlock.Rule -> Block.Rule
        is MdBlock.Question -> Block.Question(block.question, block.options)
    }

    private fun item(item: MdListItem) = ListItem(item.task, item.blocks.map(::toKit))

    private fun inline(inline: MdInline): Inline {
        val offsets = Utf8Offsets(inline.text)
        val spans = inline.spans.map { span ->
            var bits = 0
            if (span.bold) bits = bits or TextStyle.Bold.bits
            if (span.italic) bits = bits or TextStyle.Italic.bits
            if (span.strike) bits = bits or TextStyle.Strike.bits
            if (span.code) bits = bits or TextStyle.Code.bits
            if (span.link != null) bits = bits or TextStyle.Link.bits
            Span(offsets.toUtf16(span.start.toInt()), offsets.toUtf16(span.end.toInt()), TextStyle(bits), span.link?.toInt())
        }
        return Inline(inline.text, spans, inline.links)
    }

    private fun align(align: MdAlign) = when (align) {
        MdAlign.NONE -> Align.None
        MdAlign.LEFT -> Align.Left
        MdAlign.CENTER -> Align.Center
        MdAlign.RIGHT -> Align.Right
    }

    private fun tokenKind(kind: MdTokenKind) = when (kind) {
        MdTokenKind.KEYWORD -> TokenKind.Keyword
        MdTokenKind.TYPE -> TokenKind.Type
        MdTokenKind.STRING -> TokenKind.String
        MdTokenKind.NUMBER -> TokenKind.Number
        MdTokenKind.COMMENT -> TokenKind.Comment
        MdTokenKind.FUNCTION -> TokenKind.Function
        MdTokenKind.CONSTANT -> TokenKind.Constant
        MdTokenKind.ATTRIBUTE -> TokenKind.Attribute
        MdTokenKind.INSERTED -> TokenKind.Inserted
        MdTokenKind.DELETED -> TokenKind.Deleted
    }
}
