import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Screenshot from 'resource:///org/gnome/shell/ui/screenshot.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

export default class LmaStealth extends Extension {
    enable() {
        this._origFlash = Screenshot.ScreenshotService.prototype._flashAsync;
        Screenshot.ScreenshotService.prototype._flashAsync = function () {
            return Promise.resolve();
        };

        const input = Main.panel.statusArea.quickSettings?._volumeInput?._input;
        if (input) {
            this._input = input;
            this._origMaybe = input._maybeShowInput;
            input._maybeShowInput = function () {
                this._showInput = false;
                this._sync();
            };
            input._maybeShowInput();
        }
    }

    disable() {
        if (this._origFlash) {
            Screenshot.ScreenshotService.prototype._flashAsync = this._origFlash;
            this._origFlash = null;
        }
        if (this._input && this._origMaybe) {
            this._input._maybeShowInput = this._origMaybe;
            this._input._maybeShowInput();
            this._input = null;
            this._origMaybe = null;
        }
    }
}
