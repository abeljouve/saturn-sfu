// SPDX-License-Identifier: GPL-2.0-only
'use strict';
'require view';
'require fs';
'require poll';
'require ui';
'require dom';

/*
 * The state of the PON line: the service, the port, the optical module, the
 * counters of the MAC and the laser watch, read every few seconds from
 * "pon-line json".
 */

/* What the states of the service mean, and how alarming they are. */
const states = {
	'service':      [ _('In service'), 'success' ],
	'registering':  [ _('Registering'), 'notice' ],
	'provisioning': [ _('Registered, waiting for the OLT to open the traffic'), 'notice' ],
	'unconfigured': [ _('Waiting for the settings of the line'), 'warning' ],
	'waiting':      [ _('Waiting'), 'warning' ],
	'backoff':      [ _('Waiting before the next session'), 'warning' ],
	'listening':    [ _('Listening only'), 'notice' ],
	'held':         [ _('Held off by the OLT'), 'important' ],
	'tripped':      [ _('Tripped: dark until the next boot'), 'important' ],
	'refused':      [ _('Refused to start'), 'important' ],
	'stopped':      [ _('Stopped'), '' ],
	'not started':  [ _('Not started'), '' ]
};

/* Counters that are states or clocks: no rate is drawn from them. */
const plain = [ 'serdes_status', 'mac_status', 'link_10g', 'mpcp_local_time', 'module_pins', 'module_events' ];

function fetchLine() {
	return fs.exec('/usr/sbin/pon-line', [ 'json' ]).then(function(res) {
		if (res.code !== 0)
			throw new Error((res.stderr || res.stdout || _('pon-line failed')).trim());
		return JSON.parse(res.stdout);
	});
}

function label(text, kind) {
	return E('span', { 'class': 'label' + (kind ? ' ' + kind : '') }, [ text ]);
}

function yesno(value, good) {
	if (value == null)
		return '-';
	return label(value ? _('yes') : _('no'), (value === good) ? 'success' : 'warning');
}

function rows(pairs) {
	return E('table', { 'class': 'table' }, pairs.map(function(pair) {
		return E('tr', { 'class': 'tr' }, [
			E('td', { 'class': 'td left', 'width': '33%' }, [ pair[0] ]),
			E('td', { 'class': 'td left' }, [].concat(pair[1]))
		]);
	}));
}

function unit(value, suffix) {
	return (value == null || value === '') ? '-' : '%s %s'.format(value, suffix);
}

return view.extend({
	last: null,

	load: function() {
		return fetchLine().catch(function(err) {
			return { error: err.message };
		});
	},

	handleAction: function(action, ev) {
		const run = function() {
			return fs.exec('/etc/init.d/pon', [ action ]).then(function(res) {
				if (res.code !== 0)
					ui.addNotification(null, E('p', {}, [ (res.stderr || res.stdout || action).trim() ]), 'error');
			}).catch(function(err) {
				ui.addNotification(null, E('p', {}, [ err.message ]), 'error');
			}).then(L.bind(this.refresh, this));
		}.bind(this);

		const warnings = {
			'start': _('Starting the service lets the unit transmit on the PON, if its settings allow it. No other equipment may answer on this line with the same identity at the same time.'),
			'release': _('The OLT ordered this unit to keep its transmitter off for good. Release the hold only once the reason is known.')
		};

		if (!warnings[action])
			return run();

		return new Promise(function(resolve) {
			ui.showModal(_('PON line'), [
				E('p', {}, [ warnings[action] ]),
				E('div', { 'class': 'right' }, [
					E('button', {
						'class': 'btn',
						'click': function() { ui.hideModal(); resolve(); }
					}, [ _('Cancel') ]),
					' ',
					E('button', {
						'class': 'btn cbi-button-action important',
						'click': function() { ui.hideModal(); resolve(run()); }
					}, [ _('Continue') ])
				])
			]);
		});
	},

	refresh: function() {
		return fetchLine().then(L.bind(this.update, this)).catch(L.bind(function(err) {
			this.update({ error: err.message });
		}, this));
	},

	update: function(data) {
		const node = document.getElementById('pon-status');

		if (!node)
			return;

		if (data.error || !data.line) {
			dom.content(node, E('p', { 'class': 'alert-message warning' }, [ data.error || _('No answer from pon-line') ]));
			return;
		}

		const line = data.line,
		      service = line.service || {},
		      port = line.port || {},
		      module = line.module || {},
		      soc = line.soc || {},
		      state = states[service.state] || [ service.state, 'warning' ];

		const wan = Object.keys(line.wan || {}).map(function(name) {
			return [ label(name, line.wan[name] ? 'success' : ''), ' ' ];
		});

		const buttons = E('div', { 'class': 'cbi-page-actions' }, [
			E('button', {
				'class': 'btn cbi-button cbi-button-action',
				'disabled': service.enabled ? null : true,
				'title': service.enabled ? null : _('The service is disabled in the settings'),
				'click': ui.createHandlerFn(this, 'handleAction', 'start')
			}, [ _('Start') ]),
			' ',
			E('button', {
				'class': 'btn cbi-button cbi-button-negative',
				'click': ui.createHandlerFn(this, 'handleAction', 'stop')
			}, [ _('Stop') ]),
			' ',
			service.held ? E('button', {
				'class': 'btn cbi-button cbi-button-remove',
				'click': ui.createHandlerFn(this, 'handleAction', 'release')
			}, [ _('Release the hold') ]) : ''
		]);

		const counters = line.counters || {},
		      previous = this.last,
		      elapsed = previous ? (line.uptime - previous.uptime) : 0;

		const counterRows = Object.keys(counters).map(function(name) {
			const value = +counters[name];
			let rate = '';

			if (plain.indexOf(name) >= 0)
				return E('tr', { 'class': 'tr' }, [
					E('td', { 'class': 'td left' }, [ name ]),
					E('td', { 'class': 'td right' }, [ '0x%x'.format(value) ]),
					E('td', { 'class': 'td right' }, [ '' ])
				]);

			if (previous && elapsed > 0 && previous.counters[name] != null) {
				const delta = value - (+previous.counters[name]);

				if (delta >= 0)
					rate = '%.1f'.format(delta / elapsed);
			}

			return E('tr', { 'class': 'tr' }, [
				E('td', { 'class': 'td left' }, [ name ]),
				E('td', { 'class': 'td right' }, [ '%d'.format(value) ]),
				E('td', { 'class': 'td right' }, [ rate ])
			]);
		});

		const devices = line.devices || {};
		const deviceRows = Object.keys(devices).map(function(name) {
			const dev = devices[name],
			      before = (previous && previous.devices) ? previous.devices[name] : null;
			let down = '', up = '';

			if (before && elapsed > 0) {
				down = '%.2mbit/s'.format(Math.max(0, (+dev.rx_bytes - +before.rx_bytes) * 8 / elapsed));
				up = '%.2mbit/s'.format(Math.max(0, (+dev.tx_bytes - +before.tx_bytes) * 8 / elapsed));
			}

			return E('tr', { 'class': 'tr' }, [
				E('td', { 'class': 'td left' }, [ name ]),
				E('td', { 'class': 'td right' }, [ '%.2mB'.format(+dev.rx_bytes) ]),
				E('td', { 'class': 'td right' }, [ down ]),
				E('td', { 'class': 'td right' }, [ '%.2mB'.format(+dev.tx_bytes) ]),
				E('td', { 'class': 'td right' }, [ up ])
			]);
		});

		this.last = { uptime: line.uptime, counters: counters, devices: devices };

		dom.content(node, [
			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Line') ]),
				rows([
					[ _('State'), [ label(state[0], state[1]), ' ', service.why ? E('em', {}, [ service.why ]) : '' ] ],
					[ _('For'), '%t'.format(service.for || 0) ],
					[ _('WAN interfaces'), wan.length ? [].concat.apply([], wan) : '-' ],
					[ _('Service'), [
						label(service.enabled ? _('enabled') : _('disabled'), service.enabled ? 'success' : ''), ' ',
						label(service.transmit ? _('may transmit') : _('listens only'), service.transmit ? 'success' : 'notice')
					] ]
				]),
				buttons
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Optical module') ]),
				rows([
					[ _('Module'), '%s %s'.format(module.vendor || '-', module.model || '') ],
					[ _('Received power'), module.rx_dbm ? unit(module.rx_dbm, 'dBm') : _('no light') ],
					[ _('Transmitted power'), module.tx_dbm ? unit(module.tx_dbm, 'dBm') : _('no light') ],
					[ _('Temperature'), unit(module.temperature, '°C') ],
					[ _('Supply'), unit(module.supply, 'V') ],
					[ _('Laser bias current'), unit(module.bias, 'mA') ]
				]),
				E('div', { 'class': 'cbi-section-descr' }, [
					_('The powers and the bias current are those of the last burst the module sent, not an average.')
				])
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Unit') ]),
				rows([
					[ _('Temperature of the processor'), unit(soc.temperature, '°C') ],
					[ _('Temperature of the optical module'), unit(module.temperature, '°C') ]
				])
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Port') ]),
				port.error ? E('p', { 'class': 'alert-message warning' }, [ port.error ]) : rows([
					[ _('Signal from the OLT'), yesno(port.signal, true) ],
					[ _('Link'), yesno(port.link, true) ],
					[ _('Registered'), yesno(port.registered, true) ],
					[ _('User traffic open'), yesno(port.traffic, true) ],
					[ _('FEC'), port.fec || '-' ],
					[ _('Transmitter armed'), yesno(port.armed, true) ],
					[ _('Dark'), port.dark ? _('yes') : _('no') ],
					[ _('Tripped'), port.tripped ? label(_('yes'), 'important') : _('no') ],
					[ _('Module supply'), port.module_supply || '-' ]
				])
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Traffic through the CPU') ]),
				E('table', { 'class': 'table' }, [
					E('tr', { 'class': 'tr table-titles' }, [
						E('th', { 'class': 'th left' }, [ _('Device') ]),
						E('th', { 'class': 'th right' }, [ _('Received') ]),
						E('th', { 'class': 'th right' }, [ _('Rate') ]),
						E('th', { 'class': 'th right' }, [ _('Sent') ]),
						E('th', { 'class': 'th right' }, [ _('Rate') ])
					])
				].concat(deviceRows)),
				E('div', { 'class': 'cbi-section-descr' }, [
					_('Flows that the hardware routes do not go through these devices and are not counted here.')
				])
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Counters of the MAC') ]),
				E('table', { 'class': 'table' }, [
					E('tr', { 'class': 'tr table-titles' }, [
						E('th', { 'class': 'th left' }, [ _('Counter') ]),
						E('th', { 'class': 'th right' }, [ _('Value') ]),
						E('th', { 'class': 'th right' }, [ _('Per second') ])
					])
				].concat(counterRows))
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Laser watch') ]),
				E('pre', {}, [ line.laser_watch || '' ])
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Status of the driver') ]),
				E('pre', {}, [ port.text || '' ])
			])
		]);
	},

	render: function(data) {
		const node = E('div', { 'id': 'pon-status' }, [ E('em', { 'class': 'spinning' }, [ _('Loading…') ]) ]);

		window.requestAnimationFrame(L.bind(function() {
			this.update(data);
			poll.add(L.bind(this.refresh, this), 5);
		}, this));

		return E([], [
			E('h2', {}, [ _('PON line') ]),
			node
		]);
	},

	handleSave: null,
	handleSaveApply: null,
	handleReset: null
});
