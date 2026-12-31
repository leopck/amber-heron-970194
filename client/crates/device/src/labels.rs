//! Recognises buttons that send, buy, publish or delete something, so the device can ask its owner before an agent
//! presses one. A safety net only: an unlabelled button or an unusual word gets through.

/// Words (English and Malay) that make a button consequential when the label contains them as a whole word.
const WORDS: &[&str] = &[
    // English
    "send",
    "buy",
    "purchase",
    "pay",
    "checkout",
    "order",
    "publish",
    "post",
    "tweet",
    "delete",
    "remove",
    "erase",
    "trash",
    "transfer",
    "submit",
    // Malay
    "hantar",
    "hantarkan",
    "kirim",
    "kirimkan",
    "beli",
    "bayar",
    "terbit",
    "terbitkan",
    "siar",
    "siarkan",
    "padam",
    "padamkan",
    "hapus",
    "hapuskan",
    "buang",
    "pindahkan",
];

/// Chinese phrases (simplified and traditional), matched anywhere in the label.
const PHRASES: &[&str] = &[
    "发送", "發送", "购买", "購買", "支付", "付款", "下单", "下單", "结账", "結帳", "发布", "發布",
    "發佈", "发表", "發表", "删除", "刪除", "移除", "提交", "转账", "轉帳",
];

/// Single Chinese characters that only count as the whole label: inside longer labels they mean other things.
const WHOLE_LABELS: &[&str] = &["发", "發", "买", "買", "删", "刪"];

/// Terminal apps by executable name (macOS and Windows, lower case, without ".exe"); pressing Enter in one runs a
/// command.
const TERMINAL_EXECUTABLES: &[&str] = &[
    "terminal",
    "iterm2",
    "kitty",
    "alacritty",
    "wezterm-gui",
    "wezterm",
    "hyper",
    "ghostty",
    "tabby",
    "rio",
    "warp",
    "windowsterminal",
    "wt",
    "cmd",
    "powershell",
    "pwsh",
    "conhost",
    "openconsole",
    "mintty",
    "putty",
    "wsl",
];

/// Terminal apps by the name a person sees, for when the executable is not known.
const TERMINAL_NAMES: &[&str] = &[
    "terminal",
    "iterm",
    "iterm2",
    "warp",
    "kitty",
    "alacritty",
    "wezterm",
    "hyper",
    "ghostty",
    "tabby",
    "windows terminal",
    "command prompt",
    "windows powershell",
    "powershell",
    "终端",
    "終端機",
];

pub fn is_terminal(app_name: Option<&str>, executable: Option<&str>) -> bool {
    let executable = executable.map(|e| e.trim().to_lowercase());
    let executable = executable
        .as_deref()
        .map(|e| e.strip_suffix(".exe").unwrap_or(e));
    let name = app_name.map(|n| n.trim().to_lowercase());
    executable.is_some_and(|e| TERMINAL_EXECUTABLES.contains(&e))
        || name.is_some_and(|n| TERMINAL_NAMES.contains(&n.as_str()))
}

pub fn is_consequential(label: &str) -> bool {
    let lower = label.trim().to_lowercase();
    WHOLE_LABELS.contains(&lower.as_str())
        || PHRASES.iter().any(|phrase| lower.contains(phrase))
        || lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| WORDS.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::is_consequential;

    #[test]
    fn english_buttons_that_send_buy_publish_or_delete_are_recognised() {
        for label in [
            "Send",
            "SEND NOW",
            "Buy now",
            "Place order",
            "Pay $12.00",
            "Publish",
            "Post",
            "Delete",
            "Move to Trash",
            "Remove account",
            "Checkout",
        ] {
            assert!(is_consequential(label), "{label}");
        }
    }

    #[test]
    fn malay_and_chinese_buttons_are_recognised() {
        for label in [
            "Hantar",
            "Beli sekarang",
            "Bayar",
            "Terbitkan",
            "Padam",
            "Hapus",
            "发送",
            "發送",
            "立即购买",
            "購買",
            "支付",
            "发布",
            "删除",
            "刪除",
            "发",
            "買",
        ] {
            assert!(is_consequential(label), "{label}");
        }
    }

    #[test]
    fn terminals_are_recognised_by_executable_or_name() {
        assert!(super::is_terminal(Some("Terminal"), Some("Terminal")));
        assert!(super::is_terminal(None, Some("WindowsTerminal.exe")));
        assert!(super::is_terminal(Some("iTerm2"), None));
        assert!(super::is_terminal(Some("终端"), None));
        assert!(!super::is_terminal(Some("Mail"), Some("Mail")));
        assert!(!super::is_terminal(None, None));
    }

    #[test]
    fn ordinary_buttons_are_not() {
        for label in [
            "Cancel",
            "Sender settings",
            "Posts",
            "Back",
            "Open",
            "Payment history ›",
            "Reply",
            "买家秀",
            "发现",
            "",
            "Ordering tips",
        ] {
            assert!(!is_consequential(label), "{label}");
        }
    }
}
