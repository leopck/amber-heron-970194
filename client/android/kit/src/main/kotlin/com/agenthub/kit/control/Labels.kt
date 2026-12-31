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

    /**
     * Terminal apps by the name a person sees: labels.rs's `TERMINAL_NAMES` and `TERMINAL_EXECUTABLES` (agents may
     * name a desktop app; neither runs on a phone, so the list costs nothing), then Android's own.
     */
    private val TERMINAL_NAMES = setOf(
        "terminal", "iterm", "iterm2", "warp", "kitty", "alacritty", "wezterm", "wezterm-gui", "hyper", "ghostty",
        "tabby", "rio", "windows terminal", "windowsterminal", "wt", "command prompt", "cmd", "windows powershell",
        "powershell", "pwsh", "conhost", "openconsole", "mintty", "putty", "wsl", "终端", "終端機",
        "termux", "connectbot", "juicessh", "termius", "terminal emulator", "term one plus", "neoterm", "userland",
        "nethunter terminal", "material terminal",
    )

    /** Terminal apps by package, for when the name a person sees is a translation or unknown. */
    private val TERMINAL_PACKAGES = setOf(
        "com.termux", "org.connectbot", "com.sonelli.juicessh", "com.server.auditor.ssh.client", "jackpal.androidterm",
        "com.termoneplus", "io.neoterm", "tech.ula", "com.offsec.nhterm", "yarolegovich.materialterminal",
        "com.android.terminal", "com.android.virtualization.terminal",
    )

    /** Paste in an app's menus (Android's text-selection bar, long-press menus): English, Malay and Chinese. */
    private val PASTE_LABELS = setOf("paste", "tampal", "粘贴", "貼上")

    /** Whether the app in front, by its name or package, is a terminal: Enter, Ctrl+O, Ctrl+X and paste run commands in it. */
    fun isTerminal(appName: String?, packageName: String?): Boolean =
        appName?.trim()?.lowercase() in TERMINAL_NAMES || packageName?.trim() in TERMINAL_PACKAGES

    /** Whether a menu entry or button pastes, as "Paste" in the text-selection bar after a long press. */
    fun isPaste(label: String): Boolean = label.trim().lowercase() in PASTE_LABELS

    fun isConsequential(label: String): Boolean {
        val lower = label.trim().lowercase()
        return lower in WHOLE_LABELS || PHRASES.any { it in lower } || lower.split(NOT_ALPHANUMERIC).any { it in WORDS }
    }
}
