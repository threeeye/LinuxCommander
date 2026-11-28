# Linux Commander - a dual-pane file manager inspired by Total Commander
# Copyright (C) 2026 threeeye
# SPDX-License-Identifier: GPL-3.0-or-later
"""SSH / SFTP site manager dialog (like WinSCP's Login window)."""
from gi.repository import Gtk, Pango

from . import dialogs
from .remote import site_label, site_uri, ssh_config_hosts

# list columns: label, kind ("site" | "sshcfg" | "header"), index, weight, style
L_LABEL, L_KIND, L_INDEX, L_WEIGHT, L_STYLE = range(5)
RESP_CONNECT = 1

AUTH_NOTE = ("Keys, ssh-agent and ~/.ssh/config are used automatically. If the server asks for a password, "
             "you'll be asked when connecting and can choose to remember it in the system keyring.")


class SiteManager(Gtk.Dialog):
    def __init__(self, win):
        super().__init__(title="SSH / SFTP Connections", transient_for=win, modal=True)
        self.win = win
        self.sites = [dict(s) for s in win.config["sites"]]
        self.cfg_hosts = ssh_config_hosts() if win.config["show_ssh_config_hosts"] else []
        self.current = None  # ("site", i) | ("sshcfg", i) | None (new, unsaved)
        self._loading = False
        self.set_default_size(720, 420)
        self.add_button("_Close", Gtk.ResponseType.CLOSE)
        self.save_btn = self.add_button("_Save", Gtk.ResponseType.APPLY)
        self.connect_btn = self.add_button("C_onnect", RESP_CONNECT)
        self.connect_btn.get_style_context().add_class("suggested-action")
        self.set_default_response(RESP_CONNECT)

        body = Gtk.Box(spacing=12, border_width=10)
        self.get_content_area().pack_start(body, True, True, 0)

        # --- left: site list
        left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        self.store = Gtk.ListStore(str, str, int, int, int)
        self.list = Gtk.TreeView(model=self.store, headers_visible=False)
        r = Gtk.CellRendererText(ellipsize=Pango.EllipsizeMode.END)
        col = Gtk.TreeViewColumn("Site", r, text=L_LABEL, weight=L_WEIGHT, style=L_STYLE)
        self.list.append_column(col)
        self.list.get_selection().set_select_function(lambda _s, m, p, _c: m[p][L_KIND] != "header")
        self.list.get_selection().connect("changed", self._on_select)
        self.list.connect("row-activated", lambda *_: self.response(RESP_CONNECT))
        sw = Gtk.ScrolledWindow(shadow_type=Gtk.ShadowType.IN, width_request=230)
        sw.add(self.list)
        left.pack_start(sw, True, True, 0)
        bb = Gtk.Box(spacing=4)
        new_btn = Gtk.Button.new_with_mnemonic("_New Site")
        new_btn.connect("clicked", lambda *_: self._new_site())
        self.del_btn = Gtk.Button.new_with_mnemonic("_Delete")
        self.del_btn.connect("clicked", lambda *_: self._delete_site())
        bb.pack_start(new_btn, True, True, 0)
        bb.pack_start(self.del_btn, True, True, 0)
        left.pack_start(bb, False, False, 0)
        body.pack_start(left, False, False, 0)

        # --- right: site form
        grid = Gtk.Grid(row_spacing=8, column_spacing=10, hexpand=True)
        self.e_name = Gtk.Entry(placeholder_text="(optional) e.g. Web server", activates_default=True)
        self.e_host = Gtk.Entry(placeholder_text="host name, IP address or ~/.ssh/config alias",
                                activates_default=True)
        self.e_port = Gtk.SpinButton.new_with_range(1, 65535, 1)
        self.e_port.set_value(22)
        self.e_port.set_activates_default(True)
        self.e_user = Gtk.Entry(placeholder_text="(optional) default: from ~/.ssh/config or your user name",
                                activates_default=True)
        self.e_path = Gtk.Entry(placeholder_text="(optional) e.g. /var/www — default: /", activates_default=True)
        rows = (("Site _name:", self.e_name), ("_Host:", self.e_host), ("_Port:", self.e_port),
                ("_User name:", self.e_user), ("_Remote folder:", self.e_path))
        for i, (label, w) in enumerate(rows):
            lab = Gtk.Label.new_with_mnemonic(label)
            lab.set_xalign(1)
            lab.set_mnemonic_widget(w)
            grid.attach(lab, 0, i, 1, 1)
            w.set_hexpand(w is not self.e_port)
            if w is self.e_port:
                w.set_halign(Gtk.Align.START)
            grid.attach(w, 1, i, 1, 1)
            if isinstance(w, Gtk.Entry):
                w.connect("changed", self._on_form_changed)
        self.uri_label = Gtk.Label(xalign=0, selectable=True, ellipsize=Pango.EllipsizeMode.MIDDLE)
        self.uri_label.get_style_context().add_class("dim-label")
        grid.attach(self.uri_label, 1, len(rows), 1, 1)
        note = Gtk.Label(label=AUTH_NOTE, xalign=0, wrap=True, max_width_chars=50)
        note.get_style_context().add_class("dim-label")
        grid.attach(note, 0, len(rows) + 1, 2, 1)
        self.origin_label = Gtk.Label(xalign=0, wrap=True)
        grid.attach(self.origin_label, 0, len(rows) + 2, 2, 1)
        body.pack_start(grid, True, True, 0)

        self._fill_list()
        self.show_all()
        # select the first entry, or start a new site when there is nothing yet
        first = next((r for r in self.store if r[L_KIND] != "header"), None)
        if first is not None:
            self.list.get_selection().select_iter(first.iter)
        else:
            self._new_site()

    # ------------------------------------------------------------ list

    def _fill_list(self, select=None):
        self._loading = True
        self.store.clear()
        if self.sites:
            self.store.append(["Saved sites", "header", -1, 700, 0])
            for i, s in enumerate(self.sites):
                self.store.append([f"  {site_label(s)}", "site", i, 400, 0])
        if self.cfg_hosts:
            self.store.append(["From ~/.ssh/config", "header", -1, 700, 0])
            for i, s in enumerate(self.cfg_hosts):
                extra = f"  ({s['hostname']})" if s.get("hostname") else ""
                self.store.append([f"  {s['name']}{extra}", "sshcfg", i, 400, 0])
        self._loading = False
        if select is not None:
            for row in self.store:
                if (row[L_KIND], row[L_INDEX]) == select:
                    self.list.get_selection().select_iter(row.iter)
                    self.list.scroll_to_cell(row.path, None, False, 0, 0)

    def _on_select(self, sel):
        if self._loading:
            return
        model, it = sel.get_selected()
        if it is None:
            return
        kind, idx = model[it][L_KIND], model[it][L_INDEX]
        site = self.sites[idx] if kind == "site" else self.cfg_hosts[idx]
        self.current = (kind, idx)
        self._load_form(site)
        self.del_btn.set_sensitive(kind == "site")
        if kind == "sshcfg":
            self.origin_label.set_markup("<small>This host comes from ~/.ssh/config. Its host name, user and key "
                                         "are taken from there. <i>Save</i> stores a copy as your own site.</small>")
        else:
            self.origin_label.set_text("")

    def _load_form(self, site):
        self._loading = True
        self.e_name.set_text(site.get("name", "") if not site.get("ssh_config") else "")
        self.e_host.set_text(site.get("host", ""))
        self.e_port.set_value(int(site.get("port") or 22))
        self.e_user.set_text(site.get("user", ""))
        self.e_path.set_text(site.get("path", ""))
        self._loading = False
        self._on_form_changed()

    def form_site(self):
        self.e_port.update()
        return {"name": self.e_name.get_text().strip(), "host": self.e_host.get_text().strip(),
                "port": int(self.e_port.get_value()), "user": self.e_user.get_text().strip(),
                "path": self.e_path.get_text().strip()}

    def _on_form_changed(self, *_):
        site = self.form_site()
        ok = bool(site["host"])
        self.connect_btn.set_sensitive(ok)
        self.save_btn.set_sensitive(ok)
        self.uri_label.set_text(site_uri(site) if ok else "")

    def _new_site(self):
        self.list.get_selection().unselect_all()
        self.current = None
        self.del_btn.set_sensitive(False)
        self.origin_label.set_text("")
        self._load_form({})
        self.e_host.grab_focus()

    def _delete_site(self):
        if not self.current or self.current[0] != "site":
            return
        site = self.sites[self.current[1]]
        if not dialogs.confirm(self, "Delete Site", f"Delete the site “{site_label(site)}”?", ok_label="_Delete"):
            return
        del self.sites[self.current[1]]
        self._store_sites()
        self._fill_list()
        self._new_site()

    def save_current(self):
        """Store the form as a saved site (updating the selected one). Returns the saved site."""
        site = self.form_site()
        if not site["host"]:
            return None
        if self.current and self.current[0] == "site":
            idx = self.current[1]
            self.sites[idx] = site
        else:
            self.sites.append(site)
            idx = len(self.sites) - 1
        self._store_sites()
        self._fill_list(("site", idx))
        return site

    def _store_sites(self):
        self.win.config["sites"] = [dict(s) for s in self.sites]
        self.win.save_config()

    def run_dialog(self):
        """Run until Connect or Close. Returns the site to connect to, or None."""
        while True:
            resp = self.run()
            if resp == Gtk.ResponseType.APPLY:
                self.save_current()
                continue
            site = self.form_site() if resp == RESP_CONNECT and self.form_site()["host"] else None
            self.destroy()
            return site
