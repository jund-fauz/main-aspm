import tkinter as tk
from tkinter import messagebox, scrolledtext, ttk
import subprocess
import os
import threading
import json
import re
import glob
import shutil
import stat
import uuid
from datetime import datetime

from aspm_bridge import BridgeServer, BRIDGE_PORT

CONFIG_FILE = os.path.join(os.path.expanduser("~"), ".clasp_automator_config.json")
SETTINGS_FILE = os.path.join(os.path.expanduser("~"), ".clasp_automator_settings.json")
DEFAULT_DIR = r"D:\PROGRAM\@App-Script"
DEFAULT_PRESERVED = [".idea", ".gitignore", "global.d.ts", "index.d.ts", "tsconfig.json"]

def to_kebab_case(text):
    # Remove non-alphanumeric (except spaces/hyphens)
    text = re.sub(r'[^a-zA-Z0-9\s-]', '', text)
    # Replace spaces/underscores/consecutive hyphens with single hyphen
    text = re.sub(r'[\s_-]+', '-', text)
    return text.strip('-').lower()

def format_name_from_path(path):
    folder_name = os.path.basename(os.path.normpath(path))
    # Replace dashes and underscores with spaces
    name = re.sub(r'[-_]', ' ', folder_name)
    # Capitalize each word
    return name.title()

def find_webstorm():
    # Standard installs first (newest binary wins), then PATH and Toolbox scripts
    patterns = [
        os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "JetBrains", "WebStorm*", "bin", "webstorm64.exe"),
        os.path.join(os.environ.get("LOCALAPPDATA", ""), "Programs", "WebStorm*", "bin", "webstorm64.exe"),
    ]
    for pattern in patterns:
        matches = glob.glob(pattern)
        if matches:
            return max(matches, key=os.path.getmtime)

    on_path = shutil.which("webstorm64") or shutil.which("webstorm")
    if on_path:
        return on_path

    toolbox_script = os.path.join(os.environ.get("LOCALAPPDATA", ""), "JetBrains", "Toolbox", "scripts", "webstorm.cmd")
    return toolbox_script if os.path.exists(toolbox_script) else None

def looks_like_script_id(text):
    # Script IDs are ~57 chars of letters, digits, '-' and '_'; titles are shorter or have spaces
    return re.fullmatch(r'[A-Za-z0-9_-]{30,}', text) is not None

def script_id_from_url(text):
    # Editor URLs: script.google.com/u/0/home/projects/<ID>/edit or script.google.com/d/<ID>/edit
    match = re.search(r'script\.google\.com/(?:.*?/)?(?:projects|d)/([A-Za-z0-9_-]{30,})', text)
    return match.group(1) if match else None

def squash(text):
    # "Spreadsheet's Cell Manipulation" and "spreadsheets cell manipulation" compare equal
    return re.sub(r'[^a-z0-9]', '', text.lower())

def find_scripts_by_title(title, scripts):
    query = squash(title)
    exact = [s for s in scripts if squash(s['name']) == query]
    return exact or [s for s in scripts if query in squash(s['name'])]

def list_scripts():
    # clasp lists the standalone Apps Script projects in your Drive (via the Drive API)
    process = subprocess.run('clasp list --json --noShorten', shell=True, stdin=subprocess.DEVNULL,
                             capture_output=True, text=True, encoding='utf-8', errors='replace')
    try:
        return json.loads(process.stdout)
    except ValueError:
        raise RuntimeError((process.stderr or process.stdout).strip() or "clasp list returned no data")

def list_local_functions(folder):
    """Top-level functions in a cloned project, as {name: file without extension}.
    Names ending in '_' are private in Apps Script and can't be run from the editor."""
    functions = {}
    for root, dirs, files in os.walk(folder):
        dirs[:] = [d for d in dirs if not d.startswith('.') and d != 'node_modules']
        for file in sorted(files):
            if not file.endswith(('.js', '.gs', '.ts')) or file.endswith('.d.ts'):
                continue
            path = os.path.join(root, file)
            try:
                with open(path, encoding='utf-8', errors='replace') as f:
                    text = f.read()
            except OSError:
                continue
            rel = os.path.splitext(os.path.relpath(path, folder))[0].replace('\\', '/')
            for name in re.findall(r'^(?:async\s+)?function\s+([A-Za-z_$][\w$]*)\s*\(', text, re.MULTILINE):
                if not name.endswith('_'):
                    functions.setdefault(name, rel)
    return functions

RUN_STATUS_TEXT = {
    "no_tab": "the project isn't open in Chrome",
    "busy": "another function is still running in that tab",
    "editor_not_loaded": "the editor didn't load",
    "function_not_found": "function not found in the editor",
    "timeout": "no result after 7 minutes",
    "error": "error",
    "finished": "finished, but completion wasn't confirmed by the log",
}

def normalize_entry(entry):
    return os.path.normcase(os.path.normpath(entry.strip()))

def force_remove(func, path, _exc):
    # Read-only files can't be deleted on Windows until the flag is cleared
    os.chmod(path, stat.S_IWRITE)
    func(path)

def remove_item(item):
    if item.is_dir(follow_symlinks=False):
        shutil.rmtree(item.path, onexc=force_remove)
    else:
        try:
            os.remove(item.path)
        except PermissionError as e:
            force_remove(os.remove, item.path, e)

def clean_project_folder(root, preserved):
    """Delete everything in root except preserved paths (relative to root).
    Returns (kept, failed): relative paths kept, and (path, error) pairs."""
    keep = {normalize_entry(entry) for entry in preserved}
    # Folders that hold a preserved path must be entered, not deleted whole
    parents = set()
    for entry in keep:
        parent = os.path.dirname(entry)
        while parent:
            parents.add(parent)
            parent = os.path.dirname(parent)

    kept, failed = [], []

    def clean_dir(directory, rel):
        with os.scandir(directory) as entries:
            items = list(entries)
        for item in items:
            item_rel = os.path.join(rel, item.name)
            key = os.path.normcase(item_rel)
            if key in keep:
                kept.append(item_rel)
                continue
            try:
                if key in parents and item.is_dir(follow_symlinks=False):
                    clean_dir(item.path, item_rel)
                    if not os.listdir(item.path):
                        os.rmdir(item.path)
                else:
                    remove_item(item)
            except OSError as e:
                failed.append((item_rel, str(e)))

    clean_dir(root, "")
    return kept, failed

class ClaspAutomator:
    def __init__(self, root):
        self.root = root
        self.root.title("Apex Clasp Automator Pro")
        self.root.geometry("920x600")

        self.projects = self.load_config()
        self.preserved = self.load_preserved()
        self.check_vars = {}
        self.select_all_var = tk.BooleanVar(value=False)
        self.pending_runs = {}  # request id -> (label, client id)

        # Main Layout
        self.setup_ui()

        # Local server for the ASPM Bridge Chrome extension
        self.bridge = BridgeServer(
            on_message=lambda client, msg: self.root.after(0, lambda: self.handle_bridge_message(client, msg)),
            on_clients_changed=lambda clients: self.root.after(0, lambda: self.on_bridge_clients(clients)),
        )
        try:
            self.bridge.start()
        except OSError as e:
            self.bridge = None
            self.bridge_label.config(text=f"Chrome bridge off (port {BRIDGE_PORT} busy)", fg="#e74c3c")
            self.log(f"Could not start Chrome bridge on port {BRIDGE_PORT}: {e}")

    def load_config(self):
        # ... (unchanged)
        if os.path.exists(CONFIG_FILE):
            try:
                with open(CONFIG_FILE, 'r') as f:
                    return json.load(f)
            except:
                return []
        return [
            {
                "id": "1PVBNwZcg2GcKBJefV8OW1Ej-GyfkjpHpmVksmKEhKy7gW2sLBAJlIbpE",
                "path": os.path.join(DEFAULT_DIR, "master-skrip-library"),
                "version": "latest"
            },
            {
                "id": "1_PhZxIQgyq8sA5ZZ6KFF0wwjGKoWlrxclAgnhaJv41WS9iuHtfbJOu7H",
                "path": os.path.join(DEFAULT_DIR, "eceran-smg"),
                "version": "latest"
            }
        ]

    def save_config(self):
        with open(CONFIG_FILE, 'w') as f:
            json.dump(self.projects, f, indent=4)

    def load_preserved(self):
        try:
            with open(SETTINGS_FILE, 'r', encoding='utf-8') as f:
                preserved = json.load(f)["preserved"]
            if isinstance(preserved, list) and all(isinstance(entry, str) for entry in preserved):
                return preserved
        except (OSError, ValueError, KeyError, TypeError):
            pass
        return list(DEFAULT_PRESERVED)

    def save_preserved(self):
        with open(SETTINGS_FILE, 'w', encoding='utf-8') as f:
            json.dump({"preserved": self.preserved}, f, indent=4)

    def setup_ui(self):
        for widget in self.root.winfo_children():
            widget.destroy()

        # Header
        header = tk.Frame(self.root)
        header.pack(fill=tk.X, pady=10)
        tk.Label(header, text="Apps Script Project Manager", font=("Arial", 14, "bold")).pack()

        # Select All checkbox
        select_all_frame = tk.Frame(self.root)
        select_all_frame.pack(fill=tk.X, padx=20, pady=(0, 5))
        tk.Checkbutton(select_all_frame, text="Select All", variable=self.select_all_var, 
                       command=self.toggle_all, font=("Arial", 10, "bold")).pack(side=tk.LEFT)

        # Project List with Checkboxes
        list_frame = tk.LabelFrame(self.root, text="Select Projects to Clone", padx=10, pady=10)
        list_frame.pack(fill=tk.BOTH, expand=True, padx=20, pady=5)

        self.scroll_canvas = tk.Canvas(list_frame)
        self.scrollbar = ttk.Scrollbar(list_frame, orient="vertical", command=self.scroll_canvas.yview)
        self.scrollable_frame = tk.Frame(self.scroll_canvas)

        self.scrollable_frame.bind(
            "<Configure>",
            lambda e: self.scroll_canvas.configure(scrollregion=self.scroll_canvas.bbox("all"))
        )

        self.scroll_canvas.create_window((0, 0), window=self.scrollable_frame, anchor="nw")
        self.scroll_canvas.configure(yscrollcommand=self.scrollbar.set)

        self.scroll_canvas.pack(side="left", fill="both", expand=True)
        self.scrollbar.pack(side="right", fill="y")

        self.refresh_project_list()

        # Controls
        ctrl_frame = tk.Frame(self.root)
        ctrl_frame.pack(fill=tk.X, padx=20, pady=10)

        tk.Button(ctrl_frame, text="Add Project", command=self.show_add_window, bg="#3498db", fg="white").pack(side=tk.LEFT, padx=5)
        tk.Button(ctrl_frame, text="Settings", command=self.show_settings_window).pack(side=tk.LEFT, padx=5)
        self.bridge_label = tk.Label(ctrl_frame, text="Chrome: not connected", fg="grey", font=("Arial", 9))
        self.bridge_label.pack(side=tk.LEFT, padx=10)
        tk.Button(ctrl_frame, text="Clone Ulang", command=self.start_process, bg="#2ecc71", fg="white", font=("bold")).pack(side=tk.RIGHT, padx=5)

        # Log Area
        self.log_area = scrolledtext.ScrolledText(self.root, height=10, font=("Consolas", 9))
        self.log_area.pack(fill=tk.X, padx=20, pady=10)

    def toggle_all(self):
        state = self.select_all_var.get()
        for var in self.check_vars.values():
            var.set(state)

    def update_select_all_state(self):
        if not self.check_vars:
            self.select_all_var.set(False)
            return
        all_checked = all(var.get() for var in self.check_vars.values())
        self.select_all_var.set(all_checked)

    def refresh_project_list(self):
        for widget in self.scrollable_frame.winfo_children():
            widget.destroy()
        
        self.check_vars = {}
        for i, proj in enumerate(self.projects):
            name = format_name_from_path(proj['path'])
            version = proj.get('version', 'latest')
            if version != 'latest':
                name += f" (v{version})"
                
            # Default all to False (unchecked)
            var = tk.BooleanVar(value=False)
            self.check_vars[i] = var
            
            f = tk.Frame(self.scrollable_frame)
            f.pack(fill=tk.X, pady=2)
            
            cb = tk.Checkbutton(f, text=name, variable=var, font=("Arial", 10), command=self.update_select_all_state)
            cb.pack(side=tk.LEFT)
            
            tk.Label(f, text=f"({proj['path']})", fg="grey", font=("Arial", 8)).pack(side=tk.LEFT, padx=10)
            
            # side=RIGHT packs right-to-left, so WebStorm ends up to the right of Edit
            tk.Button(f, text="WebStorm", command=lambda idx=i: self.open_in_webstorm(idx), bg="#087cfa", fg="white", width=9).pack(side=tk.RIGHT, padx=2)
            tk.Button(f, text="Run", command=lambda idx=i: self.show_run_window(idx), bg="#8e44ad", fg="white", width=5).pack(side=tk.RIGHT, padx=2)
            tk.Button(f, text="Push", command=lambda idx=i: self.start_push(idx), bg="#f39c12", fg="white", width=5).pack(side=tk.RIGHT, padx=2)
            tk.Button(f, text="Edit", command=lambda idx=i: self.show_edit_window(idx), width=5).pack(side=tk.RIGHT, padx=2)
            tk.Button(f, text="Del", command=lambda idx=i: self.delete_project(idx), bg="#e74c3c", fg="white", width=5).pack(side=tk.RIGHT, padx=2)
        
        # Initial state update for 'Select All'
        self.update_select_all_state()

    def show_settings_window(self):
        win = tk.Toplevel(self.root)
        win.title("Settings")
        win.geometry("450x360")
        win.grab_set()

        tk.Label(win, text="Files/folders to keep on Clone Ulang", font=("Arial", 10, "bold")).pack(anchor="w", padx=15, pady=(15, 2))
        tk.Label(win, text="One per line, relative to the project folder.\nExamples: .idea, tsconfig.json, docs/notes.txt",
                 fg="grey", font=("Arial", 8), justify=tk.LEFT).pack(anchor="w", padx=15, pady=(0, 5))

        btn_frame = tk.Frame(win)
        btn_frame.pack(side=tk.BOTTOM, fill=tk.X, padx=15, pady=15)

        text = scrolledtext.ScrolledText(win, height=10, font=("Consolas", 10))
        text.pack(fill=tk.BOTH, expand=True, padx=15)

        def fill(entries):
            text.delete("1.0", tk.END)
            text.insert("1.0", "\n".join(entries))

        def save():
            entries = []
            seen = set()
            for line in text.get("1.0", tk.END).splitlines():
                entry = line.strip()
                if entry and normalize_entry(entry) not in seen:
                    seen.add(normalize_entry(entry))
                    entries.append(entry)

            # clasp clone refuses to run in a folder that still has this file
            if normalize_entry(".clasp.json") in seen:
                messagebox.showerror("Error", ".clasp.json can't be kept: clasp clone fails if it already exists.", parent=win)
                return

            self.preserved = entries
            self.save_preserved()
            win.destroy()

        fill(self.preserved)
        tk.Button(btn_frame, text="Reset Default", command=lambda: fill(DEFAULT_PRESERVED)).pack(side=tk.LEFT)
        tk.Button(btn_frame, text="Save", command=save, bg="#2ecc71", fg="white", width=8).pack(side=tk.RIGHT)
        tk.Button(btn_frame, text="Cancel", command=win.destroy, width=8).pack(side=tk.RIGHT, padx=5)

    def show_add_window(self):
        self.project_window("Add New Project")

    def show_edit_window(self, index):
        self.project_window("Edit Project", index)

    def project_window(self, title, index=None):
        win = tk.Toplevel(self.root)
        win.title(title)
        win.geometry("500x350")
        win.grab_set()

        # State variables
        script_title_var = tk.StringVar()
        version_var = tk.StringVar(value="latest")
        versions_list = ["latest"]
        
        # ID Row
        tk.Label(win, text="ID / URL / Title:").grid(row=0, column=0, padx=10, pady=5, sticky="e")
        id_entry = tk.Entry(win, width=40)
        id_entry.grid(row=0, column=1, padx=10, pady=5)
        id_entry.bind("<Return>", lambda e: fetch_info())
        id_entry.focus_set()
        
        # Dynamic Content Frame
        dynamic_frame = tk.Frame(win)
        
        # Title Row
        tk.Label(dynamic_frame, text="Script Title:").grid(row=0, column=0, padx=10, pady=5, sticky="e")
        title_entry = tk.Entry(dynamic_frame, width=40, textvariable=script_title_var)
        title_entry.grid(row=0, column=1, padx=10, pady=5)
        
        # Version Row
        tk.Label(dynamic_frame, text="Version:").grid(row=1, column=0, padx=10, pady=5, sticky="e")
        version_combo = ttk.Combobox(dynamic_frame, textvariable=version_var, values=versions_list, state="readonly", width=37)
        version_combo.grid(row=1, column=1, padx=10, pady=5)
        
        # Version Description Row
        tk.Label(dynamic_frame, text="Description:").grid(row=2, column=0, padx=10, pady=5, sticky="ne")
        desc_text = tk.Text(dynamic_frame, height=4, width=45, font=("Arial", 9), bg="#f0f0f0", state="disabled", wrap="word")
        desc_text.grid(row=2, column=1, padx=10, pady=5, sticky="w")
        
        # Path Row
        tk.Label(dynamic_frame, text="Local Path:").grid(row=3, column=0, padx=10, pady=5, sticky="e")
        path_entry = tk.Entry(dynamic_frame, width=60)
        path_entry.grid(row=3, column=1, padx=10, pady=5)

        # Dictionary to store version descriptions
        version_descriptions = {}

        def update_path(*args):
            title = script_title_var.get()
            version = version_var.get()
            
            # Update description text with bullet points for high readability
            desc_text.config(state="normal")
            desc_text.delete("1.0", tk.END)
            
            raw_desc = version_descriptions.get(version, "Latest version from Google Apps Script")
            
            # Split by period, clean up, and add bullet points
            sentences = [s.strip() for s in raw_desc.split('.') if s.strip()]
            if sentences:
                formatted_desc = "\n".join([f"• {s}." for s in sentences])
            else:
                formatted_desc = raw_desc
            
            desc_text.insert("1.0", formatted_desc)
            desc_text.config(state="disabled")

            if not title:
                return
            
            folder_name = to_kebab_case(title)
            if version != "latest":
                folder_name += f"-v{version}"
            
            new_path = os.path.join(DEFAULT_DIR, folder_name)
            path_entry.delete(0, tk.END)
            path_entry.insert(0, new_path)

        script_title_var.trace_add("write", update_path)
        version_var.trace_add("write", update_path)

        def search_by_title(title):
            btn_fetch.config(state="disabled", text="Searching...")

            def do_search():
                try:
                    matches = find_scripts_by_title(title, list_scripts())
                    win.after(0, lambda: show_matches(title, matches))
                except Exception as e:
                    # Bind the message now: `e` is cleared once the except block ends
                    win.after(0, lambda msg=str(e): messagebox.showerror("Search Error", msg, parent=win))
                finally:
                    win.after(0, lambda: btn_fetch.config(state="normal", text="Fetch Info"))

            threading.Thread(target=do_search).start()

        def show_matches(title, matches):
            if not matches:
                messagebox.showerror("Not Found",
                    f"No standalone Apps Script project titled \"{title}\" found in your Drive.\n\n"
                    "Scripts attached to a Spreadsheet/Doc can't be searched by title. "
                    "Open the script in the browser and paste its URL (or ID) here instead.", parent=win)
            elif len(matches) == 1:
                script = matches[0]
                if messagebox.askyesno("Confirm Project", f"Is this the right project?\n\nTitle: {script['name']}\nID: {script['id']}", parent=win):
                    use_script(script)
            else:
                pick_script(matches)

        def pick_script(matches):
            picker = tk.Toplevel(win)
            picker.title("Choose Project")
            picker.geometry("560x300")
            picker.grab_set()
            tk.Label(picker, text=f"{len(matches)} projects match. Pick the right one:", font=("Arial", 10, "bold")).pack(anchor="w", padx=10, pady=(10, 5))

            btns = tk.Frame(picker)
            btns.pack(side=tk.BOTTOM, fill=tk.X, padx=10, pady=10)
            listbox = tk.Listbox(picker, font=("Consolas", 9), activestyle="none")
            listbox.pack(fill=tk.BOTH, expand=True, padx=10)
            for s in matches:
                listbox.insert(tk.END, f"{s['name']}  —  {s['id']}")
            listbox.selection_set(0)

            def choose(*_):
                selected = listbox.curselection()
                if selected:
                    picker.destroy()
                    use_script(matches[selected[0]])

            listbox.bind("<Double-Button-1>", choose)
            tk.Button(btns, text="Use Selected", command=choose, bg="#2ecc71", fg="white").pack(side=tk.RIGHT)
            tk.Button(btns, text="Cancel", command=picker.destroy).pack(side=tk.RIGHT, padx=5)

        def use_script(script):
            if index is not None:
                # Editing: swap in the new ID and let the normal fetch fill title/version/path
                id_entry.delete(0, tk.END)
                id_entry.insert(0, script['id'])
                fetch_info()
                return

            if any(p['id'] == script['id'] for p in self.projects):
                messagebox.showwarning("Already Added", f"\"{script['name']}\" is already in the project list.", parent=win)
                return

            self.projects.append({
                "id": script['id'],
                "path": os.path.join(DEFAULT_DIR, to_kebab_case(script['name'])),
                "version": "latest"
            })
            self.save_config()
            self.refresh_project_list()
            self.log(f"Added project: {script['name']} ({script['id']})")
            win.destroy()

        def fetch_info():
            script_id = id_entry.get().strip()
            if not script_id:
                messagebox.showerror("Error", "Please enter a Script ID, editor URL or title first", parent=win)
                return
            url_id = script_id_from_url(script_id)
            if url_id:
                script_id = url_id
                id_entry.delete(0, tk.END)
                id_entry.insert(0, script_id)
            if not looks_like_script_id(script_id):
                search_by_title(script_id)
                return

            btn_fetch.config(state="disabled", text="Fetching...")
            
            def do_fetch():
                try:
                    # Fetch Title
                    title = "New Script"
                    list_cmd = f'clasp list --json'
                    process = subprocess.Popen(list_cmd, shell=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                    stdout, _ = process.communicate()
                    if stdout:
                        try:
                            scripts = json.loads(stdout)
                            for s in scripts:
                                if s['id'] == script_id:
                                    title = s['name']
                                    break
                        except: pass
                    
                    # Fetch Versions
                    versions = ["latest"]
                    new_descriptions = {"latest": "Latest version from Google Apps Script"}
                    ver_cmd = f'clasp versions "{script_id}"'
                    process = subprocess.Popen(ver_cmd, shell=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                    stdout, _ = process.communicate()
                    if stdout:
                        # Parse versions: lines like "7 - Description"
                        matches = re.findall(r'^(\d+)\s+-\s+(.*)$', stdout, re.MULTILINE)
                        for ver, desc in matches:
                            versions.append(ver)
                            new_descriptions[ver] = desc
                        
                        # Sort and put 'latest' at top, then descending versions
                        ver_nums = sorted([int(v) for v in versions if v.isdigit()], reverse=True)
                        versions = ["latest"] + [str(v) for v in ver_nums]

                    win.after(0, lambda: update_ui(title, versions, new_descriptions))
                except Exception as e:
                    win.after(0, lambda msg=str(e): messagebox.showerror("Fetch Error", msg))
                finally:
                    win.after(0, lambda: btn_fetch.config(state="normal", text="Fetch Info"))

            threading.Thread(target=do_fetch).start()

        def update_ui(title, versions, new_descriptions):
            nonlocal version_descriptions
            version_descriptions = new_descriptions
            script_title_var.set(title)
            version_combo['values'] = versions
            if index is not None and str(self.projects[index].get('version', 'latest')) in versions:
                 version_var.set(str(self.projects[index].get('version', 'latest')))
            else:
                version_var.set("latest")
            
            win.geometry("500x450") # Adjust size for description
            dynamic_frame.grid(row=2, column=0, columnspan=2, pady=10)
            btn_save.grid(row=3, column=1, pady=20)

        btn_fetch = tk.Button(win, text="Fetch Info", command=fetch_info, bg="#3498db", fg="white")
        btn_fetch.grid(row=1, column=1, sticky="e", padx=10)

        btn_save = tk.Button(win, text="Save Project", command=lambda: save(), bg="#2ecc71", fg="white")

        if index is not None:
            id_entry.insert(0, self.projects[index]['id'])
            # Trigger fetch automatically for edit
            fetch_info()
            path_entry.insert(0, self.projects[index]['path']) # Restore manual path if edited

        def save():
            new_id = id_entry.get().strip()
            new_path = path_entry.get().strip()
            new_version = version_var.get()
            
            if not new_id or not new_path:
                messagebox.showerror("Error", "All fields are required")
                return
            
            new_data = {
                "id": new_id, 
                "path": new_path,
                "version": new_version
            }
            if index is not None:
                self.projects[index] = new_data
            else:
                self.projects.append(new_data)
            
            self.save_config()
            self.refresh_project_list()
            win.destroy()

    def delete_project(self, index):
        if messagebox.askyesno("Confirm", "Delete this project from list?"):
            del self.projects[index]
            self.save_config()
            self.refresh_project_list()

    def open_in_webstorm(self, index):
        path = os.path.normpath(self.projects[index]['path'])
        if not os.path.isdir(path):
            messagebox.showerror("Folder Not Found", f"Project folder does not exist yet:\n{path}\n\nRun 'Clone Ulang' first.")
            return

        webstorm = find_webstorm()
        if not webstorm:
            messagebox.showerror("WebStorm Not Found", "Could not find WebStorm on this computer.")
            return

        try:
            subprocess.Popen([webstorm, path])
            self.log(f"Opening in WebStorm: {path}")
        except OSError as e:
            messagebox.showerror("WebStorm Error", str(e))

    def start_push(self, index):
        path = os.path.normpath(self.projects[index]['path'])
        # Without its own .clasp.json, clasp searches parent folders and could push to the wrong project
        if not os.path.isfile(os.path.join(path, ".clasp.json")):
            messagebox.showerror("Not a Clasp Project", f"No .clasp.json found in:\n{path}\n\nRun 'Clone Ulang' first.")
            return
        threading.Thread(target=self.push_project, args=(path,)).start()

    def push_project(self, path):
        name = format_name_from_path(path)
        self.log(f"\n> Pushing {name}...")
        if self.run_command('clasp push', cwd=path):
            self.log(f"SUCCESS: {name} pushed.")
        else:
            self.log(f"FAILED: {name} push failed. Check log above.")

    def show_run_window(self, index):
        proj = self.projects[index]
        path = os.path.normpath(proj['path'])
        functions = list_local_functions(path) if os.path.isdir(path) else {}

        win = tk.Toplevel(self.root)
        win.title(f"Run Function - {format_name_from_path(path)}")
        win.geometry("440x190")
        win.grab_set()

        tk.Label(win, text="Function:").grid(row=0, column=0, padx=10, pady=(15, 2), sticky="e")
        fn_var = tk.StringVar(value=next(iter(functions), ""))
        combo = ttk.Combobox(win, textvariable=fn_var, values=list(functions), width=38)
        combo.grid(row=0, column=1, padx=10, pady=(15, 2), sticky="w")
        combo.focus_set()

        file_label = tk.Label(win, fg="grey", font=("Arial", 8))
        file_label.grid(row=1, column=1, padx=10, sticky="w")

        def show_file(*_):
            file = functions.get(fn_var.get().strip())
            file_label.config(text=f"in {file}.gs" if file else "Not in the local clone: the extension will search every file")

        fn_var.trace_add("write", show_file)
        show_file()

        reload_var = tk.BooleanVar(value=True)
        tk.Checkbutton(win, text="Reload the editor tab first (picks up pushed code)",
                       variable=reload_var).grid(row=2, column=0, columnspan=2, padx=10, pady=(10, 0), sticky="w")

        def run():
            name = fn_var.get().strip()
            if not re.fullmatch(r'[A-Za-z_$][\w$]*', name):
                messagebox.showerror("Error", "Enter a function name", parent=win)
                return
            if self.run_function(proj, name, functions.get(name), reload_var.get(), parent=win):
                win.destroy()

        combo.bind("<Return>", lambda e: run())
        tk.Button(win, text="Run in Chrome", command=run, bg="#8e44ad", fg="white").grid(row=3, column=1, padx=10, pady=15, sticky="e")

    def run_function(self, proj, name, file_hint, reload, parent=None):
        client = self.bridge.pick_client(proj['id']) if self.bridge else None
        if client is None:
            messagebox.showerror("Chrome Not Connected",
                                 "No Chrome with the ASPM Bridge extension is connected.\n\n"
                                 "Load the chrome-extension folder in chrome://extensions (Developer mode > Load unpacked) "
                                 "and keep Chrome open.", parent=parent)
            return False

        request_id = uuid.uuid4().hex[:8]
        label = f"{format_name_from_path(proj['path'])} > {name}()"
        try:
            client.send({"type": "run", "id": request_id, "scriptId": proj['id'], "functionName": name,
                         "fileHint": file_hint or "", "reload": reload})
        except OSError as e:
            messagebox.showerror("Chrome Bridge Error", str(e), parent=parent)
            return False

        self.pending_runs[request_id] = (label, client.id)
        where = "in its open tab" if proj['id'] in client.script_ids else "(opening the editor tab)"
        self.log(f"\n> Running {label} in Chrome {where}...")
        return True

    def on_bridge_clients(self, clients):
        if clients:
            self.bridge_label.config(text=f"Chrome: connected ({len(clients)})", fg="#27ae60")
        else:
            self.bridge_label.config(text="Chrome: not connected", fg="grey")
        # Runs sent to a Chrome that went away will never report back
        alive = {c.id for c in clients}
        for request_id, (label, client_id) in list(self.pending_runs.items()):
            if client_id not in alive:
                del self.pending_runs[request_id]
                self.log(f"FAILED: {label}: Chrome disconnected before reporting a result.")

    def handle_bridge_message(self, client, msg):
        entry = self.pending_runs.get(msg.get('id'))
        if not entry:
            return
        label = entry[0]

        if msg.get('type') == 'progress':
            stage = msg.get('stage')
            if stage == 'needs_attention':
                detail = msg.get('message') or "A dialog is waiting in the editor."
                self.log(f"[{label}] Waiting for your confirmation in Chrome: {detail}")
                self.root.bell()
                messagebox.showwarning("Confirm in Chrome",
                                       f"{label} needs your confirmation in Chrome "
                                       f"(e.g. authorizing the script).\n\n{detail}\n\n"
                                       "The run continues once you confirm there.", parent=self.root)
            else:
                text = {"tab_opened": "Opened the editor tab", "reloading": "Reloading the editor tab",
                        "selecting": "Selecting the function", "started": "Execution started"}.get(stage, stage)
                self.log(f"[{label}] {text}")

        elif msg.get('type') == 'result':
            del self.pending_runs[msg['id']]
            for row in msg.get('logs') or []:
                self.log(f"    {row.get('time', '')}  {row.get('level', '')}  {row.get('message', '')}")
            status = msg.get('status')
            if status == 'completed':
                self.log(f"SUCCESS: {label} completed.")
            else:
                reason = RUN_STATUS_TEXT.get(status, status)
                detail = f" - {msg['message']}" if msg.get('message') else ""
                self.log(f"FAILED: {label}: {reason}{detail}")

    def log(self, message):
        timestamp = datetime.now().strftime("[%Y-%m-%d %H:%M:%S]")
        full_message = f"{timestamp} {message}\n"
        # Safely update the GUI from background threads
        self.root.after(0, lambda: self._safe_log_insert(full_message))

    def _safe_log_insert(self, full_message):
        self.log_area.insert(tk.END, full_message)
        self.log_area.see(tk.END)


    def run_command(self, cmd, cwd=None):
        try:
            # Run with specific CWD to avoid global .clasp.json conflicts
            # stdin is closed so a clasp prompt fails instead of waiting forever for input
            process = subprocess.Popen(cmd, shell=True, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=cwd)
            stdout, stderr = process.communicate()

            output = (stdout or "").strip()
            error_output = (stderr or "").strip()
            
            # Clean up encoding artifacts (like â””â”€)
            def clean_text(text):
                return text.encode('ascii', 'ignore').decode('ascii').strip()

            output = clean_text(output)
            error_output = clean_text(error_output)
            
            if output: self.log(output)
            if error_output: self.log(error_output)
            
            # CRITICAL: Clasp sometimes returns 0 even on failure
            # If "already exists" is in ANY part of the output, it's a failure for a clean clone
            combined = (output + error_output).lower()
            if "already exists" in combined:
                return False
                
            return process.returncode == 0
        except Exception as e:
            self.log(f"Process Exception: {str(e)}")
            return False

    def process_logic(self):
        selected_indices = [i for i, v in self.check_vars.items() if v.get()]
        if not selected_indices:
            messagebox.showwarning("Warning", "No projects selected!")
            return

        self.log("=== Starting Automation ===")
        
        # DEFINITIVE FIX: Remove stray .clasp.json in home AND drive roots
        potential_conflicts = [
            os.path.expanduser("~/.clasp.json"),
            r"D:\.clasp.json",
            r"C:\.clasp.json"
        ]
        for conflict_path in potential_conflicts:
            if os.path.exists(conflict_path):
                self.log(f"Removing conflict file: {conflict_path}")
                try: os.remove(conflict_path)
                except: pass

        for idx in selected_indices:
            proj = self.projects[idx]
            clean_path = os.path.normpath(proj['path'])
            name = format_name_from_path(clean_path)
            version = proj.get('version', 'latest')
            
            version_str = f" (v{version})" if version != "latest" else ""
            self.log(f"\n> Processing {name}{version_str}...")
            
            # 1. Make sure the folder exists
            try:
                os.makedirs(clean_path, exist_ok=True)
            except Exception as e:
                self.log(f"FAILED to create directory: {str(e)}")
                continue

            # 2. Clean everything except the preserved files/folders
            self.log(f"Cleaning: {clean_path}")
            try:
                kept, failed = clean_project_folder(clean_path, self.preserved)
            except OSError as e:
                self.log(f"FAILED to clean folder: {str(e)}")
                continue
            if kept:
                self.log(f"Kept: {', '.join(kept)}")
            for failed_path, error in failed:
                self.log(f"Could not delete {failed_path}: {error}")

            # 3. Clone with target as CWD
            self.log(f"Cloning from Google...")
            # clasp clone [scriptId] [versionNumber]
            clone_args = f'"{proj["id"]}"'
            if version != "latest":
                clone_args += f' {version}'
                
            success = self.run_command(f'clasp clone {clone_args} --rootDir .', cwd=clean_path)
            
            if success:
                self.log(f"SUCCESS: {name} updated.")
            else:
                self.log(f"FAILED: {name} clone failed. Check log above.")

        self.log("\n=== Finished ===")
        messagebox.showinfo("Done", "Selected projects processed!")

    def start_process(self):
        threading.Thread(target=self.process_logic).start()

if __name__ == "__main__":
    root = tk.Tk()
    app = ClaspAutomator(root)
    root.mainloop()
