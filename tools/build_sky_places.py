#!/usr/bin/env python3
"""Cook local GeoNames archives into HyprDeck's searchable, sorted observer TSV.

No network access. Obtain the free named files from GeoNames first. The data
files stay outside Git; the generated sources note carries their attribution.
"""
import argparse
from collections import defaultdict
from contextlib import contextmanager
from pathlib import Path
import hashlib
import io
import os
import subprocess
import tempfile
import zipfile


SOURCES = {
    'cities500.zip': 'https://download.geonames.org/export/dump/cities500.zip',
    'admin1CodesASCII.txt': 'https://download.geonames.org/export/dump/admin1CodesASCII.txt',
    'allCountries.zip': 'https://download.geonames.org/export/zip/allCountries.zip',
    **{f'{country}_full.csv.zip': f'https://download.geonames.org/export/zip/{country}_full.csv.zip'
       for country in ('CA', 'GB', 'NL')},
}


def clean(value):
    return ' '.join(value.split())


def name_key(value):
    return clean(value).lower()


def postal_key(value):
    return ''.join(c for c in value.lower() if c not in '- \t\r\n')


def location(lat, lon):
    try:
        lat, lon = float(lat), float(lon)
    except ValueError:
        return None
    return (lat, lon) if -90 <= lat <= 90 and -180 <= lon <= 180 else None


@contextmanager
def rows(path, extension='.txt'):
    with zipfile.ZipFile(path) as archive:
        choices = [n for n in archive.namelist() if n.endswith(extension) and '/' not in n]
        if len(choices) != 1:
            raise ValueError(f'Expected one data table in {path.name}')
        with archive.open(choices[0]) as raw, io.TextIOWrapper(raw, encoding='utf-8') as stream:
            yield (line.rstrip('\r\n').split('\t') for line in stream)


def label_for(name, region, country):
    parts = list(dict.fromkeys(clean(p) for p in (name, region, country) if clean(p)))
    return ', '.join(parts)


def city_aliases(record):
    primary, ascii_name = record[1:3]
    original = {clean(primary), clean(ascii_name)} - {''}
    # Common Latin transliterations/exonyms complement the primary and ASCII
    # names without multiplying the table by every historic transliteration.
    extra = (clean(n) for n in record[3].split(','))
    extras = [n for n in extra if 2 <= len(n) <= 52 and n.isascii() and n[0].isalpha()
              and not any(c.isdigit() for c in n) and n not in original][:8]
    return original, set(extras)


def uniform(zones):
    return next(iter(zones)) if len(zones) == 1 else ''


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('source_dir', type=Path)
    p.add_argument('output', type=Path)
    a = p.parse_args()
    a.output.parent.mkdir(parents=True, exist_ok=True)
    sources = {name: a.source_dir / name for name in SOURCES}
    required = ['cities500.zip', 'admin1CodesASCII.txt', 'allCountries.zip']
    if any(not sources[n].is_file() for n in required):
        p.error('source directory must contain cities500.zip, admin1CodesASCII.txt, allCountries.zip')
    sources = {n: path for n, path in sources.items() if path.is_file()}
    regions = {}
    with sources['admin1CodesASCII.txt'].open(encoding='utf-8') as f:
        for line in f:
            cols = line.rstrip('\r\n').split('\t')
            if len(cols) >= 3:
                regions[cols[0]] = (clean(cols[1]), clean(cols[2]))
    per_place = defaultdict(set)
    per_region = defaultdict(set)
    per_country = defaultdict(set)
    with tempfile.TemporaryDirectory(dir=a.output.parent, prefix='.places-build-') as scratch:
        work = Path(scratch)
        with (work / 'unsorted.tsv').open('w', encoding='utf-8', newline='\n') as out:
            def emit(kind, key, rank, label, place, tz):
                if key and all(ch not in key for ch in '\t\n\r'):
                    lat, lon = place
                    out.write(f'{kind}\t{key}\t{rank:010d}\t{label}\t{lat:.5f}\t{lon:.5f}\t{tz}\n')

            with rows(sources['cities500.zip']) as cities:
                for rec in cities:
                    if len(rec) < 19:
                        continue
                    coords = location(rec[4], rec[5])
                    if coords is None:
                        continue
                    country, region, tz = rec[8], rec[10], clean(rec[17])
                    name = clean(rec[1])
                    display_region, ascii_region = regions.get(f'{country}.{region}', ('', ''))
                    label = label_for(name, display_region, country)
                    try:
                        population = min(max(int(rec[14]), 0), 999999999)
                    except ValueError:
                        population = 0
                    primary, aliases = city_aliases(rec)
                    region_keys = {name_key(zone) for zone in (region, display_region, ascii_region)} - {''}
                    if tz:
                        for zone in region_keys:
                            per_region[country, zone].add(tz)
                        per_country[country].add(tz)
                    for alias in primary | aliases:
                        key = name_key(alias)
                        if tz:
                            for zone in region_keys:
                                per_place[country, zone, key].add(tz)
                        emit('city', key, 999999999 - population, label, coords, tz)
                    for alias in primary:
                        for q in {country, display_region, ascii_region, region if country in ('US','CA','AU') else ''} - {''}:
                            emit('city', name_key(f'{alias}, {q}'), 999999999 - population,
                                 label, coords, tz)

            for path in (v for k, v in sources.items() if k not in required[:2]):
                with rows(path) as codes:
                    for rec in codes:
                        if len(rec) < 12:
                            continue
                        country, full, place, admin, region = rec[:5]
                        coords = location(rec[9], rec[10])
                        code = postal_key(full)
                        if coords is None or not code or not country:
                            continue
                        # Do not guess across a region whose sampled cities disagree
                        # about time zone. A postal center is a place, not an address.
                        region_keys = {name_key(zone) for zone in (region, admin)} - {''}
                        place_zones = {tz for z in region_keys
                                       for tz in per_place.get((country, z, name_key(place)), ())}
                        region_zones = {tz for z in region_keys for tz in per_region.get((country, z), ())}
                        tz = (uniform(place_zones) if place_zones else
                              uniform(region_zones) if region_zones else
                              uniform(per_country.get(country, ())))
                        accuracy = int(rec[11]) if rec[11].isdigit() else 0
                        label = label_for(f'{clean(full)} · {clean(place)}', admin, country)
                        emit('postal', code, max(0, 9 - accuracy), label, coords, tz)
        subprocess.run(['sort','--unique','--buffer-size=128M','--temporary-directory',str(work),
                        '-o',str(work / 'sorted.tsv'),str(work / 'unsorted.tsv')],
                       env={**os.environ,'LC_ALL':'C'},check=True)
        counts = defaultdict(int)
        with (work / 'sorted.tsv').open('rb') as src, (work / 'final.tsv').open('wb') as dst:
            for line in src:
                kind, key, _, rest = line.split(b'\t',3)
                dst.write(kind + b'\t' + key + b'\t' + rest)
                counts[kind.decode()] += 1
        info = ['GeoNames, https://www.geonames.org/export/',
                'Licensed under Creative Commons Attribution 4.0, https://creativecommons.org/licenses/by/4.0/',
                'Contains Royal Mail data, Royal Mail copyright and database right 2022 (full UK file).',
                'Changes: sampled populated places and postal centers normalized, joined for time-zone hints, '
                'expanded by name aliases, sorted, and deduplicated. Geographic coverage is incomplete.',
                'Sources (SHA-256 of downloaded files):']
        for name, path in sources.items():
            with path.open('rb') as f:
                digest = hashlib.file_digest(f, 'sha256').hexdigest()
            info.append(f'{digest}  {SOURCES[name]}')
        (work / 'sources.txt').write_text('\n'.join(info)+'\n',encoding='utf-8')
        os.replace(work / 'final.tsv', a.output)
        os.replace(work / 'sources.txt', a.output.with_name(a.output.name + '.sources.txt'))
        for kind, n in sorted(counts.items()):
            print(f'{kind}: {n:,} indexed rows (includes aliases or shared codes)')
        print(f'{a.output.stat().st_size:,} bytes')


if __name__ == '__main__':
    main()
