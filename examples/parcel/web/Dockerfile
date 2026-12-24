ARG PYTHON=python:3.13-alpine
FROM ${PYTHON} AS packages
WORKDIR /build
COPY requirements.txt .
RUN python -m pip install --no-cache-dir --disable-pip-version-check \
    --only-binary=:all: --require-hashes --no-compile \
    --target /opt/packages -r requirements.txt

FROM ${PYTHON} AS release
WORKDIR /srv
COPY --from=packages /opt/packages /opt/packages
ENV PYTHONPATH=/opt/packages PYTHONDONTWRITEBYTECODE=1
COPY app.py index.tpl ./
RUN --network=none python -c "import bottle, packaging, waitress, app"
EXPOSE 8000
CMD ["python", "-u", "app.py"]
