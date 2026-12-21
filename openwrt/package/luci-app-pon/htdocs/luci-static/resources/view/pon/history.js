// SPDX-License-Identifier: GPL-2.0-only
'use strict';
'require view';
'require fs';
'require poll';
'require dom';

/*
 * The history of the line, as the service wrote it: when the connection
 * came up, when it went down and why, with how long each lasted.
 */

const events = {
	'start':      [ _('Service started'), '' ],
	'stop':       [ _('Service stopped'), '' ],
	'link-up':    [ _('Signal from the OLT'), 'notice' ],
	'link-down':  [ _('No signal from the OLT'), 'warning' ],
	'registered': [ _('Registered'), 'notice' ],
	'up':         [ _('Connection up'), 'success' ],
	'down':       [ _('Connection down'), 'important' ],
	'tripped':    [ _('Port tripped'), 'important' ],
	'held':       [ _('Held off by the OLT'), 'important' ],
	'released':   [ _('Hold released'), 'notice' ]
};

function fetchLine() {
	return fs.exec('/usr/sbin/pon-line', [ 'json' ]).then(function(res) {
		if (res.code !== 0)
			throw new Error((res.stderr || res.stdout || _('pon-line failed')).trim());
		return JSON.parse(res.stdout);
	});
}

function when(time) {
	return new Date(time * 1000).toLocaleString();
}

/*
 * Walks the events in the order they happened and says, for each end of a
 * connection, how long it had lasted, and for each start, how long the line
 * had been down. A connection that a restart of the unit ended has no end
 * of its own: it is closed at the first event of the next boot.
 */
function annotate(history) {
	let upSince = null, downSince = null, boot = null;
	const cuts = [];

	history.forEach(function(ev) {
		ev.note = '';

		if (boot != null && ev.boot !== boot && upSince != null) {
			ev.note = _('the unit restarted while the connection was up');
			cuts.push({ from: null, to: ev.time, restart: true });
			upSince = null;
			downSince = null;
		}
		boot = ev.boot;

		if (ev.event === 'up') {
			if (downSince != null) {
				ev.note = _('after %t down').format(Math.max(0, ev.time - downSince));
				cuts[cuts.length - 1].to = ev.time;
			}
			upSince = ev.time;
			downSince = null;
		}
		else if (upSince != null && (ev.event === 'down' || ev.event === 'stop' || ev.event === 'tripped' || ev.event === 'held')) {
			ev.note = _('after %t up').format(Math.max(0, ev.time - upSince));
			if (ev.event !== 'stop') {
				downSince = ev.time;
				cuts.push({ from: ev.time, to: null, restart: false });
			}
			upSince = null;
		}
	});

	return { upSince: upSince, downSince: downSince, cuts: cuts };
}

return view.extend({
	load: function() {
		return fetchLine().catch(function(err) {
			return { error: err.message };
		});
	},

	update: function(data) {
		const node = document.getElementById('pon-history');

		if (!node)
			return;

		if (data.error || !data.history) {
			dom.content(node, E('p', { 'class': 'alert-message warning' }, [ data.error || _('No answer from pon-line') ]));
			return;
		}

		const history = data.history.slice(),
		      now = data.line.time,
		      summary = annotate(history);

		const within = function(seconds) {
			return summary.cuts.filter(function(cut) {
				return (cut.from || cut.to) >= now - seconds;
			}).length;
		};

		const longest = summary.cuts.reduce(function(max, cut) {
			return (cut.from != null && cut.to != null) ? Math.max(max, cut.to - cut.from) : max;
		}, 0);

		let current;

		if (summary.upSince != null)
			current = _('Up for %t, since %s').format(Math.max(0, now - summary.upSince), when(summary.upSince));
		else if (summary.downSince != null)
			current = _('Down for %t, since %s').format(Math.max(0, now - summary.downSince), when(summary.downSince));
		else
			current = _('No connection recorded');

		const rows = history.reverse().map(function(ev) {
			const known = events[ev.event] || [ ev.event, '' ];

			return E('tr', { 'class': 'tr' }, [
				E('td', { 'class': 'td left', 'style': 'white-space:nowrap' }, [ when(ev.time) ]),
				E('td', { 'class': 'td left' }, [ E('span', { 'class': 'label' + (known[1] ? ' ' + known[1] : '') }, [ known[0] ]) ]),
				E('td', { 'class': 'td left' }, [ ev.detail || '' ]),
				E('td', { 'class': 'td left' }, [ ev.note ])
			]);
		});

		dom.content(node, [
			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Connection') ]),
				E('table', { 'class': 'table' }, [
					E('tr', { 'class': 'tr' }, [
						E('td', { 'class': 'td left', 'width': '33%' }, [ _('Now') ]),
						E('td', { 'class': 'td left' }, [ current ])
					]),
					E('tr', { 'class': 'tr' }, [
						E('td', { 'class': 'td left' }, [ _('Cuts in the last 24 hours, 7 days, 30 days') ]),
						E('td', { 'class': 'td left' }, [ '%d, %d, %d'.format(within(86400), within(7 * 86400), within(30 * 86400)) ])
					]),
					E('tr', { 'class': 'tr' }, [
						E('td', { 'class': 'td left' }, [ _('Longest cut recorded') ]),
						E('td', { 'class': 'td left' }, [ longest ? '%t'.format(longest) : '-' ])
					])
				])
			]),

			E('div', { 'class': 'cbi-section' }, [
				E('h3', {}, [ _('Events') ]),
				rows.length ? E('table', { 'class': 'table' }, [
					E('tr', { 'class': 'tr table-titles' }, [
						E('th', { 'class': 'th left' }, [ _('Date') ]),
						E('th', { 'class': 'th left' }, [ _('Event') ]),
						E('th', { 'class': 'th left' }, [ _('Detail') ]),
						E('th', { 'class': 'th left' }, [ _('Duration') ])
					])
				].concat(rows)) : E('em', {}, [ _('Nothing recorded yet.') ]),
				E('div', { 'class': 'cbi-section-descr' }, [
					_('The unit has no clock of its own: the events of a boot are dated from the last one of that boot, when the clock was most likely set from the network.')
				])
			])
		]);
	},

	render: function(data) {
		const node = E('div', { 'id': 'pon-history' }, [ E('em', { 'class': 'spinning' }, [ _('Loading…') ]) ]);

		window.requestAnimationFrame(L.bind(function() {
			this.update(data);
			poll.add(L.bind(function() {
				return fetchLine().then(L.bind(this.update, this)).catch(function() {});
			}, this), 30);
		}, this));

		return E([], [
			E('h2', {}, [ _('PON line: history') ]),
			node
		]);
	},

	handleSave: null,
	handleSaveApply: null,
	handleReset: null
});
