// Deutsche Auswahl für Datum und Monat, unabhängig von der Sprache des Browsers.
// Eingabefelder mit data-datum zeigen TT.MM.JJJJ, mit data-monat MM/JJJJ. Ein Klick ins Feld
// öffnet einen Kalender bzw. die Monate eines Jahres. Tippen geht weiter, der Server versteht
// auch JJJJ-MM-TT. Ohne JavaScript bleibt es ein Textfeld.
(function () {
    "use strict";
    var MONTHS = ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August",
        "September", "Oktober", "November", "Dezember"];
    var SHORT = ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"];
    var DAYS = ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"];
    var popup = null;
    var field = null;
    var view = null;

    function pad(n) {
        return (n < 10 ? "0" : "") + n;
    }

    function isMonth(input) {
        return input.hasAttribute("data-monat");
    }

    function daysIn(year, month) {
        return new Date(year, month, 0).getDate();
    }

    function parse(text, monthOnly) {
        var t = (text || "").trim();
        var m;
        var p = null;
        if (monthOnly) {
            if ((m = /^(\d{1,2})[./](\d{4})$/.exec(t))) {
                p = { y: +m[2], m: +m[1], d: 1 };
            } else if ((m = /^(\d{4})-(\d{1,2})(-\d{1,2})?$/.exec(t))) {
                p = { y: +m[1], m: +m[2], d: 1 };
            }
        } else if ((m = /^(\d{1,2})\.(\d{1,2})\.(\d{4})$/.exec(t))) {
            p = { y: +m[3], m: +m[2], d: +m[1] };
        } else if ((m = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(t))) {
            p = { y: +m[1], m: +m[2], d: +m[3] };
        }
        if (!p || p.m < 1 || p.m > 12 || p.d < 1 || p.d > daysIn(p.y, p.m)) {
            return null;
        }
        return p;
    }

    function format(p, monthOnly) {
        return monthOnly ? pad(p.m) + "/" + p.y : pad(p.d) + "." + pad(p.m) + "." + p.y;
    }

    function today() {
        var now = new Date();
        return { y: now.getFullYear(), m: now.getMonth() + 1, d: now.getDate() };
    }

    function same(a, b, monthOnly) {
        return !!a && !!b && a.y === b.y && a.m === b.m && (monthOnly || a.d === b.d);
    }

    function node(tag, className, text) {
        var element = document.createElement(tag);
        if (className) {
            element.className = className;
        }
        if (text !== undefined) {
            element.textContent = text;
        }
        if (tag === "button") {
            element.type = "button";
        }
        return element;
    }

    function close() {
        if (popup) {
            popup.parentNode.removeChild(popup);
        }
        popup = null;
        field = null;
        view = null;
    }

    function choose(p) {
        var input = field;
        input.value = format(p, isMonth(input));
        close();
        input.dispatchEvent(new Event("input", { bubbles: true }));
        input.dispatchEvent(new Event("change", { bubbles: true }));
    }

    function step(delta) {
        if (isMonth(field)) {
            view.y += delta;
        } else {
            view.m += delta;
            if (view.m < 1) {
                view.m = 12;
                view.y -= 1;
            } else if (view.m > 12) {
                view.m = 1;
                view.y += 1;
            }
        }
        render();
    }

    function render() {
        var monthOnly = isMonth(field);
        var selected = parse(field.value, monthOnly);
        var now = today();
        popup.textContent = "";
        var head = node("div", "datum-head");
        var previous = node("button", "datum-nav", "‹");
        previous.setAttribute("aria-label", monthOnly ? "Vorjahr" : "Vormonat");
        previous.addEventListener("click", function () { step(-1); });
        var next = node("button", "datum-nav", "›");
        next.setAttribute("aria-label", monthOnly ? "Folgejahr" : "Folgemonat");
        next.addEventListener("click", function () { step(1); });
        head.appendChild(previous);
        head.appendChild(node("span", "datum-title",
            monthOnly ? String(view.y) : MONTHS[view.m - 1] + " " + view.y));
        head.appendChild(next);
        popup.appendChild(head);

        var grid = node("div", monthOnly ? "datum-grid datum-months" : "datum-grid");
        if (monthOnly) {
            SHORT.forEach(function (name, index) {
                var p = { y: view.y, m: index + 1, d: 1 };
                var cell = node("button", "datum-cell", name);
                cell.setAttribute("aria-label", MONTHS[index] + " " + view.y);
                mark(cell, p, selected, now, true);
                grid.appendChild(cell);
            });
        } else {
            DAYS.forEach(function (name) {
                grid.appendChild(node("span", "datum-weekday", name));
            });
            // Montag zuerst: getDay() zählt ab Sonntag
            var offset = (new Date(view.y, view.m - 1, 1).getDay() + 6) % 7;
            for (var i = 0; i < offset; i += 1) {
                grid.appendChild(node("span"));
            }
            for (var day = 1; day <= daysIn(view.y, view.m); day += 1) {
                var p = { y: view.y, m: view.m, d: day };
                var cell = node("button", "datum-cell", String(day));
                cell.setAttribute("aria-label", format(p, false));
                mark(cell, p, selected, now, false);
                grid.appendChild(cell);
            }
        }
        popup.appendChild(grid);

        var foot = node("div", "datum-foot");
        var current = node("button", "datum-today", monthOnly ? "Dieser Monat" : "Heute");
        current.addEventListener("click", function () { choose(now); });
        foot.appendChild(current);
        popup.appendChild(foot);
    }

    function mark(cell, p, selected, now, monthOnly) {
        if (same(p, selected, monthOnly)) {
            cell.className += " selected";
        }
        if (same(p, now, monthOnly)) {
            cell.className += " today";
        }
        cell.addEventListener("click", function () { choose(p); });
    }

    function place() {
        var rect = field.getBoundingClientRect();
        var width = popup.offsetWidth;
        var left = rect.left + window.pageXOffset;
        var room = document.documentElement.clientWidth + window.pageXOffset - width - 8;
        popup.style.left = Math.max(window.pageXOffset + 8, Math.min(left, room)) + "px";
        popup.style.top = rect.bottom + window.pageYOffset + 4 + "px";
    }

    function open(input) {
        if (field === input) {
            return;
        }
        close();
        field = input;
        var start = parse(input.value, isMonth(input)) || today();
        view = { y: start.y, m: start.m };
        popup = node("div", "datum-popup");
        popup.setAttribute("role", "dialog");
        popup.setAttribute("aria-label", isMonth(input) ? "Monat wählen" : "Datum wählen");
        // Der Fokus bleibt im Eingabefeld, damit man weiter tippen kann
        popup.addEventListener("mousedown", function (event) { event.preventDefault(); });
        // Klicks im Kalender schließen ihn nicht, auch wenn render() den Knopf ersetzt hat
        popup.addEventListener("click", function (event) { event.stopPropagation(); });
        render();
        document.body.appendChild(popup);
        place();
    }

    function target(event) {
        var element = event.target;
        return element && element.matches && element.matches("input[data-datum], input[data-monat]")
            ? element
            : null;
    }

    document.addEventListener("click", function (event) {
        var input = target(event);
        if (input && !input.disabled && !input.readOnly) {
            open(input);
        } else if (popup && !popup.contains(event.target)) {
            close();
        }
    });

    document.addEventListener("keydown", function (event) {
        if (!popup) {
            var input = target(event);
            if (input && event.key === "ArrowDown") {
                event.preventDefault();
                open(input);
            }
            return;
        }
        if (event.key === "Escape") {
            close();
        }
    });

    // Beim Tippen springt der Kalender zum eingegebenen Monat
    document.addEventListener("input", function (event) {
        if (popup && event.target === field) {
            var p = parse(field.value, isMonth(field));
            if (p) {
                view = { y: p.y, m: p.m };
                render();
            }
        }
    });

    document.addEventListener("focusout", function (event) {
        if (popup && event.target === field && !popup.contains(event.relatedTarget)) {
            close();
        }
    });

    window.addEventListener("resize", close);
    // htmx tauscht Teile der Seite aus, das Feld kann danach fehlen
    document.addEventListener("htmx:beforeSwap", close);
})();
