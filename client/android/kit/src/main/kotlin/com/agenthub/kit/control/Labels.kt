package com.agenthub.kit.control

/**
 * Recognises buttons that send, buy, publish or delete something, so the phone can ask its owner before an agent
 * presses one. A safety net only: an unlabelled button or an unusual word gets through. Same lists and rules as
 * client/crates/device/src/labels.rs; keep them in step.
 */
object Labels {
    /** Words (English and Malay) that make a button consequential when the label contains them as a whole word. */
    private val WORDS = setOf(
        "send", "buy", "purchase", "pay", "checkout", "order", "publish", "post", "tweet", "delete", "remove", "erase",
        "trash", "transfer", "submit",
        "hantar", "hantarkan", "kirim", "kirimkan", "beli", "bayar", "terbit", "terbitkan", "siar", "siarkan", "padam",
        "padamkan", "hapus", "hapuskan", "buang", "pindahkan",
    )

    /** Chinese phrases (simplified and traditional), matched anywhere in the label. */
    private val PHRASES = listOf(
        "发送", "發送", "购买", "購買", "支付", "付款", "下单", "下單", "结账", "結帳", "发布", "發布", "發佈", "发表", "發表",
        "删除", "刪除", "移除", "提交", "转账", "轉帳",
    )

    /** Single Chinese characters that only count as the whole label: inside longer labels they mean other things. */
    private val WHOLE_LABELS = setOf("发", "發", "买", "買", "删", "刪")

    private val NOT_ALPHANUMERIC = Regex("[^\\p{L}\\p{N}]+")

    fun isConsequential(label: String): Boolean {
        val lower = label.trim().lowercase()
        return lower in WHOLE_LABELS || PHRASES.any { it in lower } || lower.split(NOT_ALPHANUMERIC).any { it in WORDS }
    }
}
