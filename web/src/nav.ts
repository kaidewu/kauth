// On a phone the index scrolls sideways, so the current page may start out of sight.
document.querySelector(".index [aria-current]")?.scrollIntoView({ block: "nearest", inline: "center" });
